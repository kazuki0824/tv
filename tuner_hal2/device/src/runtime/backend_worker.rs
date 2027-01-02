use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use maleicacid_tuner_hal2_common::os_abi::{
    last_errno, raw_ioctl_noarg, raw_ioctl_ptr, raw_ioctl_word,
};
use maleicacid_tuner_hal2_common::{
    compose_primary_cleanup_failure, device_node_path_has_valid_bytes, FrontendBackendKind,
    FrontendDevicePath, FrontendIsdbtPartialReceptionRequirement, FrontendRuntimeId,
    FrontendSystem, FrontendTuneRequest, HalError, HalErrorDetail, HalInternalKind,
    HalInvalidArgumentKind, PoisonTrackedMutex, RuntimeLockKind,
};

use super::reader::{FrontendLiveReaderDescriptor, FrontendLiveReaderDescriptorKind};
use super::thread_result_owner::{ThreadResultOwner, ThreadResultPoll, ThreadResultWaitFailure};
use super::tune_txn::{apply_backend_tune, BackendTuneOps, BackendTuneStep};
use crate::dvb;
use crate::dvb::abi::{
    DtvProperties, DtvProperty, DTV_CLEAR, FE_HAS_CARRIER, FE_HAS_LOCK, FE_READ_STATUS,
    FE_SET_PROPERTY, FE_SET_VOLTAGE, SEC_VOLTAGE_13, SEC_VOLTAGE_18, SEC_VOLTAGE_OFF,
};
use crate::px4;
use crate::px4::abi::{
    ptx_enable_lnb_power_scalar, ptx_set_system_mode_scalar, PtxFreq, PtxTmccTsidList,
    ERRNO_EAGAIN, ERRNO_EALREADY, ERRNO_EINVAL, ERRNO_ENOSYS, ERRNO_ENOTTY, PTXT_SET_LNB_VOLTAGE,
    PTX_DISABLE_LNB_POWER, PTX_GET_LOCK_STATUS, PTX_GET_TMCC_PARTIAL_RECEPTION,
    PTX_GET_TMCC_TSID_LIST, PTX_SET_CHANNEL, PTX_START_STREAMING, PTX_STOP_STREAMING,
};
use crate::px4::{classify_tmcc_tsid_read, decode_tmcc_tsid_list, Px4TmccTsidListObservation};
use crate::runtime::{FrontendSignalState, FrontendWorkerContext};

/// PX4・Linux DVBのopen file descriptionをfrontendの選局sessionとLNB給電で共有する。
/// 電圧・leaseの正本はservice runtimeのLnbRegistryにあり、ここではFDの寿命と
/// 当該FDのioctl成功を物理適用の証跡として使用できるかだけを管理する。
#[derive(Clone, Debug)]
pub struct FrontendControlFd(Arc<FrontendControlFdInner>);

#[derive(Debug)]
struct FrontendControlFdInner {
    backend: FrontendBackendKind,
    device_path: FrontendDevicePath,
    state: PoisonTrackedMutex<FrontendControlFdState>,
}

#[derive(Debug, Default)]
struct FrontendControlFdState {
    file: Weak<File>,
    worker: Weak<BackendSessionFile>,
    retained_power: Option<Arc<File>>,
    // PX4の失敗後はdriver内部のフラグと実電圧が一致するとは限らない。
    px4_apply_uncertainty: Option<HalError>,
}

#[derive(Debug)]
struct BackendSessionFile(Arc<File>);

impl std::ops::Deref for BackendSessionFile {
    type Target = File;

    fn deref(&self) -> &File {
        &self.0
    }
}

struct BackendLiveReader {
    file: File,
    // readerがsessionより長く残る場合も、別workerに同じFDを再利用させない。
    _session: Arc<BackendSessionFile>,
}

impl Read for BackendLiveReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.file.read(buf)
    }
}

impl From<File> for BackendSessionFile {
    fn from(file: File) -> Self {
        Self(Arc::new(file))
    }
}

impl PartialEq for FrontendControlFd {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for FrontendControlFd {}

impl FrontendControlFd {
    /// 同じbackend・control nodeを使う論理FrontendだけがこのFDを共有する。
    pub fn new(backend: FrontendBackendKind, device_path: FrontendDevicePath) -> Self {
        Self(Arc::new(FrontendControlFdInner {
            backend,
            device_path,
            state: PoisonTrackedMutex::new(
                FrontendControlFdState::default(),
                RuntimeLockKind::FrontendControlFd,
            ),
        }))
    }

    pub(super) fn backend(&self) -> FrontendBackendKind {
        self.0.backend
    }

    fn validate_identity(
        &self,
        backend: FrontendBackendKind,
        path: &FrontendDevicePath,
    ) -> Result<(), HalError> {
        if self.0.backend == backend
            && &self.0.device_path == path
            && device_node_path_has_valid_bytes(self.0.device_path.as_path())
            && device_node_path_has_valid_bytes(path.as_path())
        {
            return Ok(());
        }
        Err(HalError::internal(
            HalInternalKind::InvariantViolation,
            format!(
                "frontend control FDのbackend/nodeが一致しません: bound={}/{} requested={}/{}",
                self.0.backend.as_hint(),
                self.0.device_path.display(),
                backend.as_hint(),
                path.display()
            ),
        ))
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, FrontendControlFdState>, HalError> {
        self.0.state.lock().map_err(HalError::LockPoisoned)
    }

    fn open_worker(
        &self,
        backend: FrontendBackendKind,
        path: &FrontendDevicePath,
        open: impl FnOnce() -> Result<File, HalError>,
    ) -> Result<Arc<BackendSessionFile>, HalError> {
        self.validate_identity(backend, path)?;
        let mut state = self.lock()?;
        if state.worker.upgrade().is_some() {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "frontend control FD already has a worker",
            ));
        }
        let file = state.open(open)?;
        let worker = Arc::new(BackendSessionFile(file));
        state.worker = Arc::downgrade(&worker);
        Ok(worker)
    }

    /// host試験で物理openだけを置き換え、実際の共有FDのmutex境界とworker寿命を保持する。
    #[cfg(feature = "test-px4-session")]
    pub fn retain_worker_for_test(
        &self,
        open: impl FnOnce() -> Result<File, HalError>,
    ) -> Result<impl core::fmt::Debug, HalError> {
        self.open_worker(self.0.backend, &self.0.device_path, open)
    }

    /// host試験で最初の物理給電成功だけを置き換え、正規のFD保持を検証する。
    #[cfg(feature = "test-px4-session")]
    pub fn retain_dvb_power_for_test(&self, file: File) -> FrontendBackendLnbApplyOutcome {
        self.apply_voltage(
            FrontendBackendKind::LinuxDvb,
            &self.0.device_path,
            FrontendLnbVoltage::Voltage15V,
            || Ok(file),
            |_| Ok(()),
        )
    }

    pub fn has_active_worker(&self) -> Result<bool, HalError> {
        // service lock内からも照会する。物理open中のFDは使用中として扱い、
        // 機器I/Oの完了を待たない。強参照は取得せず、最後のFDをここで閉じない。
        Ok(self
            .0
            .state
            .try_lock()
            .map_err(HalError::LockPoisoned)?
            .map_or(true, |state| state.worker.strong_count() != 0))
    }

    /// 同一control FDの給電用参照の有無だけを返す。電圧の確定値は管理しない。
    pub fn has_retained_power(&self) -> Result<bool, HalError> {
        // retained_powerの強参照がある間、open()は同じfileを返し続ける。
        Ok(self.lock()?.retained_power.is_some())
    }

    fn apply_voltage(
        &self,
        backend: FrontendBackendKind,
        path: &FrontendDevicePath,
        voltage: FrontendLnbVoltage,
        open: impl FnOnce() -> Result<File, HalError>,
        apply: impl FnOnce(&File) -> Result<(), HalError>,
    ) -> FrontendBackendLnbApplyOutcome {
        if let Err(error) = self.validate_identity(backend, path) {
            return FrontendBackendLnbApplyOutcome::Rejected(error);
        }
        let file = match self.lock().and_then(|mut state| state.open(open)) {
            Ok(file) => file,
            Err(error) => return FrontendBackendLnbApplyOutcome::Rejected(error),
        };
        let result = apply(&file);
        // 電圧変更に失敗した場合は実電圧が不明なので、明示的な安全状態への復帰までFDを保持する。
        let mut state = match self.lock() {
            Ok(state) => state,
            Err(error) => return FrontendBackendLnbApplyOutcome::Indeterminate(error),
        };
        let result = if backend == FrontendBackendKind::Px4CharDevice {
            match result {
                Err(error) => {
                    state
                        .px4_apply_uncertainty
                        .get_or_insert_with(|| error.clone());
                    Err(error)
                }
                Ok(()) if voltage == FrontendLnbVoltage::None => {
                    // pinned px4 driverはGPIO OFF失敗後もlnb_power=falseを確定する。
                    // 同一FDへのOFF再要求はGPIOに触れず成功し得る。物理OFFの証跡にはしない。
                    state.px4_apply_uncertainty.clone().map_or(Ok(()), Err)
                }
                Ok(()) => {
                    state.px4_apply_uncertainty = None;
                    Ok(())
                }
            }
        } else {
            result
        };
        state.retained_power = if result.is_ok() && voltage == FrontendLnbVoltage::None {
            None
        } else {
            Some(file)
        };
        match result {
            Ok(()) => FrontendBackendLnbApplyOutcome::Applied,
            Err(error) => FrontendBackendLnbApplyOutcome::Indeterminate(error),
        }
    }
}

impl FrontendControlFdState {
    fn open(
        &mut self,
        open: impl FnOnce() -> Result<File, HalError>,
    ) -> Result<Arc<File>, HalError> {
        if let Some(file) = self.file.upgrade() {
            return Ok(file);
        }
        let file = Arc::new(open()?);
        self.file = Arc::downgrade(&file);
        Ok(file)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FrontendBackendTunePlan {
    frontend_id: FrontendRuntimeId,
    generation: u64,
    backend: FrontendBackendKind,
    device_path: FrontendDevicePath,
    request: FrontendTuneRequest,
    control_fd: Option<FrontendControlFd>,
}

impl FrontendBackendTunePlan {
    pub(super) fn worker_identity(&self) -> (FrontendRuntimeId, u64) {
        (self.frontend_id, self.generation)
    }

    pub fn new(
        frontend_id: FrontendRuntimeId,
        generation: u64,
        backend: FrontendBackendKind,
        device_path: FrontendDevicePath,
        request: FrontendTuneRequest,
    ) -> Self {
        Self {
            frontend_id,
            generation,
            backend,
            device_path,
            request,
            control_fd: None,
        }
    }

    pub fn frontend_id(&self) -> FrontendRuntimeId {
        self.frontend_id
    }

    pub fn with_frontend_control_fd(mut self, control_fd: FrontendControlFd) -> Self {
        self.control_fd = Some(control_fd);
        self
    }

    pub fn validate_worker_generation(&self, worker_generation: u64) -> Result<(), HalError> {
        if self.generation == worker_generation {
            return Ok(());
        }
        Err(HalError::internal(
            HalInternalKind::InvariantViolation,
            format!(
                "frontend backend選局planの世代が一致しません: plan={} worker={}",
                self.generation, worker_generation
            ),
        ))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FrontendBackendSessionKind {
    Px4 { control_path: FrontendDevicePath },
    Dvb { frontend_path: FrontendDevicePath },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrontendTmccPartialReceptionObservation {
    Pending,
    Available(bool),
}

pub type FrontendTmccTsidListObservation = Px4TmccTsidListObservation;

pub struct FrontendBackendSession {
    kind: FrontendBackendSessionKind,
    file: Arc<BackendSessionFile>,
    initial_signal_state: FrontendSignalState,
    partial_reception: FrontendIsdbtPartialReceptionRequirement,
    px4_channel_apply_result: Option<Px4ChannelApplyResult>,
    streaming_started: AtomicBool,
    #[cfg(feature = "test-px4-session")]
    test_io: Option<TestPx4SessionIo>,
}

#[cfg(feature = "test-px4-session")]
struct TestPx4SessionIo {
    reader: Box<dyn Fn() -> Box<dyn Read + Send> + Send + Sync>,
    stop: Box<dyn Fn() -> Result<(), HalError> + Send + Sync>,
}

impl core::fmt::Debug for FrontendBackendSession {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FrontendBackendSession")
            .field("kind", &self.kind)
            .field("fd", &self.file.as_raw_fd())
            .field("initial_signal_state", &self.initial_signal_state)
            .field("partial_reception", &self.partial_reception)
            .field("px4_channel_apply_result", &self.px4_channel_apply_result)
            .field(
                "streaming_started",
                &self.streaming_started.load(Ordering::Acquire),
            )
            .finish()
    }
}

impl FrontendBackendSession {
    /// ホスト回帰専用。選局I/Oだけを省いて正規のcontrol FDとreaderの寿命を検証する。
    #[cfg(any(test, feature = "test-px4-session"))]
    pub fn open_session_for_test(
        backend: FrontendBackendKind,
        control: &FrontendControlFd,
        file: File,
    ) -> Result<Self, HalError> {
        let path = control.0.device_path.clone();
        let file = control.open_worker(backend, &path, || Ok(file))?;
        let kind = match backend {
            FrontendBackendKind::LinuxDvb => FrontendBackendSessionKind::Dvb {
                frontend_path: path,
            },
            FrontendBackendKind::Px4CharDevice => {
                FrontendBackendSessionKind::Px4 { control_path: path }
            }
        };
        Ok(Self {
            kind,
            file,
            initial_signal_state: FrontendSignalState::NoSignal,
            partial_reception: FrontendIsdbtPartialReceptionRequirement::Unspecified,
            px4_channel_apply_result: None,
            streaming_started: AtomicBool::new(false),
            #[cfg(feature = "test-px4-session")]
            test_io: None,
        })
    }

    /// ホスト回帰専用。実セッションのSTART/STOP状態管理を使い、物理I/Oだけを置換する。
    #[cfg(feature = "test-px4-session")]
    pub fn new_test_px4(
        file: File,
        reader: impl Fn() -> Box<dyn Read + Send> + Send + Sync + 'static,
        stop: impl Fn() -> Result<(), HalError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            kind: FrontendBackendSessionKind::Px4 {
                control_path: FrontendDevicePath::new("/dev/test-px4"),
            },
            file: Arc::new(BackendSessionFile::from(file)),
            initial_signal_state: FrontendSignalState::Locked,
            partial_reception: FrontendIsdbtPartialReceptionRequirement::Unspecified,
            px4_channel_apply_result: None,
            streaming_started: AtomicBool::new(false),
            test_io: Some(TestPx4SessionIo {
                reader: Box::new(reader),
                stop: Box::new(stop),
            }),
        }
    }

    pub fn open_and_submit(plan: &FrontendBackendTunePlan) -> Result<Self, HalError> {
        Self::open_and_submit_with_previous(plan, None)
    }

    pub fn open_and_submit_with_previous(
        plan: &FrontendBackendTunePlan,
        previous_request: Option<FrontendTuneRequest>,
    ) -> Result<Self, HalError> {
        Self::open_and_submit_with_previous_report(plan, previous_request)
            .map_err(FrontendBackendSubmitFailure::into_error)
    }

    pub fn open_and_submit_with_previous_report(
        plan: &FrontendBackendTunePlan,
        previous_request: Option<FrontendTuneRequest>,
    ) -> Result<Self, FrontendBackendSubmitFailure> {
        let mut executor =
            FrontendBackendTuneExecutor::open(plan, previous_request).map_err(|error| {
                FrontendBackendSubmitFailure {
                    generation: plan.generation,
                    error,
                    rollback_succeeded: true,
                    step: None,
                    rollback_failure: None,
                }
            })?;
        apply_backend_tune(&mut executor, &plan.request).map_err(|failure| {
            FrontendBackendSubmitFailure {
                generation: plan.generation,
                error: failure.error,
                rollback_succeeded: failure.rollback_failure.is_none(),
                step: Some(failure.step),
                rollback_failure: failure.rollback_failure,
            }
        })?;
        Ok(executor.into_session())
    }

    pub fn initial_signal_state(&self) -> FrontendSignalState {
        self.initial_signal_state
    }

    pub fn partial_reception_requirement(&self) -> FrontendIsdbtPartialReceptionRequirement {
        self.partial_reception
    }

    pub fn px4_channel_apply_result(&self) -> Option<Px4ChannelApplyResult> {
        self.px4_channel_apply_result
    }

    pub fn streaming_started(&self) -> bool {
        self.streaming_started.load(Ordering::Acquire)
    }

    fn start_streaming_after_lock_with(
        &self,
        start_streaming: impl FnOnce() -> Result<(), HalError>,
    ) -> Result<(), HalError> {
        if self.streaming_started() {
            return Ok(());
        }
        if self
            .streaming_started
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(());
        }
        if let Err(error) = start_streaming() {
            self.streaming_started.store(false, Ordering::Release);
            return Err(error);
        }
        Ok(())
    }

    pub fn start_streaming_after_lock(&self) -> Result<(), HalError> {
        let FrontendBackendSessionKind::Px4 { control_path } = &self.kind else {
            return Ok(());
        };
        self.start_streaming_after_lock_with(|| {
            #[cfg(feature = "test-px4-session")]
            if self.test_io.is_some() {
                return Ok(());
            }
            px4_streaming_ioctl(
                control_path,
                self.file.as_raw_fd(),
                PTX_START_STREAMING,
                "PTX_START_STREAMING",
            )
        })
    }

    pub fn observe_signal_state(&self) -> Result<FrontendSignalState, HalError> {
        #[cfg(feature = "test-px4-session")]
        if self.test_io.is_some() {
            return Ok(FrontendSignalState::Locked);
        }
        read_backend_signal_state(&self.kind, &self.file)
    }

    pub fn observe_tmcc_partial_reception(
        &self,
    ) -> Result<FrontendTmccPartialReceptionObservation, HalError> {
        let FrontendBackendSessionKind::Px4 { control_path } = &self.kind else {
            return Err(HalError::Unsupported(
                "TMCC部分受信情報の読み戻しはpx4でのみ利用できます",
            ));
        };
        classify_tmcc_partial_reception_read(read_px4_boolean(
            control_path,
            self.file.as_raw_fd(),
            PTX_GET_TMCC_PARTIAL_RECEPTION,
            "PTX_GET_TMCC_PARTIAL_RECEPTION",
        ))
    }

    pub fn observe_tmcc_tsid_list(&self) -> Result<FrontendTmccTsidListObservation, HalError> {
        let FrontendBackendSessionKind::Px4 { control_path } = &self.kind else {
            return Err(HalError::Unsupported(
                "TMCC TSID一覧の読み戻しはpx4でのみ利用できます",
            ));
        };
        let mut raw = PtxTmccTsidList::default();
        let read = ioctl_ptr(
            "px4",
            Some(control_path.as_path().to_path_buf()),
            self.file.as_raw_fd(),
            PTX_GET_TMCC_TSID_LIST,
            &mut raw,
            "PTX_GET_TMCC_TSID_LIST",
        )
        .and_then(|()| decode_tmcc_tsid_list(control_path, raw));
        classify_tmcc_tsid_read(read)
    }

    pub fn open_live_reader(
        &self,
        descriptor: &FrontendLiveReaderDescriptor,
    ) -> Result<Box<dyn Read + Send>, HalError> {
        match (&self.kind, &descriptor.kind) {
            (
                FrontendBackendSessionKind::Px4 { control_path },
                FrontendLiveReaderDescriptorKind::Px4DuplicatedControlFd { .. },
            ) => {
                #[cfg(feature = "test-px4-session")]
                if let Some(test_io) = &self.test_io {
                    return Ok((test_io.reader)());
                }
                let file = self.file.try_clone().map_err(|error| HalError::Io {
                    backend: "px4",
                    operation: "live reader fd複製",
                    path: Some(control_path.as_path().to_path_buf()),
                    errno: error.raw_os_error(),
                    detail: HalErrorDetail::new(error.to_string()),
                })?;
                Ok(Box::new(BackendLiveReader {
                    file,
                    _session: Arc::clone(&self.file),
                }))
            }
            (
                FrontendBackendSessionKind::Dvb { frontend_path },
                FrontendLiveReaderDescriptorKind::DvbDvrDevice { dvr_path },
            ) => {
                let expected_path = dvb::dvr_path_for_frontend_path(frontend_path.as_path());
                if expected_path.as_deref() != Some(dvr_path.as_path())
                    || !device_node_path_has_valid_bytes(dvr_path.as_path())
                {
                    return Err(HalError::internal(
                        HalInternalKind::InvariantViolation,
                        format!(
                            "DVB frontendとlive readerのadapterまたは番号が一致しません: frontend={} dvr={}",
                            frontend_path.display(),
                            dvr_path.display()
                        ),
                    ));
                }
                let file = OpenOptions::new()
                    .read(true)
                    .custom_flags(dvb::abi::O_NONBLOCK)
                    .open(dvr_path.as_path())
                    .map_err(|error| HalError::Io {
                        backend: "dvb",
                        operation: "live DVR readerのopen",
                        path: Some(dvr_path.as_path().to_path_buf()),
                        errno: error.raw_os_error(),
                        detail: HalErrorDetail::new(error.to_string()),
                    })?;
                Ok(Box::new(BackendLiveReader {
                    file,
                    _session: Arc::clone(&self.file),
                }))
            }
            _ => Err(HalError::internal(
                maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                "frontend backend sessionとlive readerのdescriptor種別が一致しません",
            )),
        }
    }

    pub fn close(self) -> Result<(), HalError> {
        match self.kind {
            FrontendBackendSessionKind::Dvb { .. } => Ok(()),
            FrontendBackendSessionKind::Px4 { .. } => self.stop(),
        }
    }

    pub fn stop(&self) -> Result<(), HalError> {
        match &self.kind {
            FrontendBackendSessionKind::Px4 { control_path } => {
                if !self.streaming_started() {
                    return Ok(());
                }
                let stop_ioctl = || {
                    px4_streaming_ioctl(
                        control_path,
                        self.file.as_raw_fd(),
                        PTX_STOP_STREAMING,
                        "PTX_STOP_STREAMING",
                    )
                };
                #[cfg(feature = "test-px4-session")]
                let result = self
                    .test_io
                    .as_ref()
                    .map_or_else(stop_ioctl, |io| (io.stop)());
                #[cfg(not(feature = "test-px4-session"))]
                let result = stop_ioctl();
                if result.is_ok() {
                    self.streaming_started.store(false, Ordering::Release);
                }
                result
            }
            FrontendBackendSessionKind::Dvb { frontend_path } => {
                let mut prop = DtvProperty::with_data(DTV_CLEAR, 0);
                let mut props = DtvProperties {
                    num: 1,
                    props: &mut prop as *mut DtvProperty,
                };
                ioctl_ptr(
                    "dvb",
                    Some(frontend_path.as_path().to_path_buf()),
                    self.file.as_raw_fd(),
                    FE_SET_PROPERTY,
                    &mut props,
                    "FE_SET_PROPERTY(DTV_CLEAR)",
                )
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FrontendBackendSubmitFailure {
    pub generation: u64,
    pub error: HalError,
    pub rollback_succeeded: bool,
    pub step: Option<BackendTuneStep>,
    pub rollback_failure: Option<super::tune_txn::BackendTuneRollbackFailure>,
}

impl FrontendBackendSubmitFailure {
    pub fn cleanup_result(&self) -> Result<(), HalError> {
        if self.rollback_succeeded {
            Ok(())
        } else {
            Err(self.clone().into_error())
        }
    }

    pub fn indeterminate(generation: u64, error: HalError) -> Self {
        frontend_backend_submit_thread_failure(generation, error)
    }

    pub fn into_error(self) -> HalError {
        let Some(step) = self.step else {
            return self.error;
        };
        let rollback_error = self.rollback_failure.as_ref().map(|failure| {
            HalError::cleanup_failed(
                "frontend backend選局の巻き戻し",
                format!("段階={:?} エラー={}", failure.step, failure.error),
            )
        });
        let rollback_detail = if self.rollback_succeeded {
            "巻き戻しに成功しました"
        } else {
            "巻き戻しに失敗しました"
        };
        let cleanup = rollback_error.unwrap_or_else(|| {
            HalError::cleanup_failed(
                "frontend backend選局トランザクション",
                format!(
                    "generation={} step={step:?} {rollback_detail}",
                    self.generation
                ),
            )
        });
        compose_primary_cleanup_failure("frontend backend submit失敗", self.error, cleanup)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FrontendBackendSubmitDisposition {
    Claim,
    Abort,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum FrontendBackendSubmitReady {
    Submitted,
    Failed,
}

#[derive(Debug)]
enum FrontendBackendSubmitThreadOutcome {
    Claimed(FrontendBackendSession),
    Failed(FrontendBackendSubmitFailure),
    Aborted(Result<(), HalError>),
}

#[derive(Debug)]
#[must_use = "frontend backend submit ticketは取得、取消し、または回収器への移管が必要です"]
pub(super) struct FrontendBackendSubmitTicket {
    generation: u64,
    ready: Receiver<FrontendBackendSubmitReady>,
    disposition: SyncSender<FrontendBackendSubmitDisposition>,
    owner: Option<ThreadResultOwner<FrontendBackendSubmitThreadOutcome>>,
}

#[derive(Debug)]
pub(super) enum FrontendBackendSubmitWait {
    Completed(Result<FrontendBackendSession, FrontendBackendSubmitFailure>),
    TimedOut(FrontendBackendSubmitTicket),
    WaitFailed {
        ticket: FrontendBackendSubmitTicket,
        error: HalError,
    },
}

impl FrontendBackendSubmitTicket {
    pub fn start(
        plan: FrontendBackendTunePlan,
        previous_request: Option<FrontendTuneRequest>,
    ) -> Result<Self, HalError> {
        let generation = plan.generation;
        Self::start_with(generation, move || {
            FrontendBackendSession::open_and_submit_with_previous_report(&plan, previous_request)
        })
    }

    fn start_with(
        generation: u64,
        submit: impl FnOnce() -> Result<FrontendBackendSession, FrontendBackendSubmitFailure>
            + Send
            + 'static,
    ) -> Result<Self, HalError> {
        let (ready_sender, ready) = mpsc::sync_channel(1);
        let (disposition, disposition_receiver) = mpsc::sync_channel(1);
        let owner = ThreadResultOwner::start("maleicacid-frontend-submit", move || {
            match submit() {
                Ok(session) => {
                    if ready_sender
                        .send(FrontendBackendSubmitReady::Submitted)
                        .is_err()
                    {
                        return Ok(FrontendBackendSubmitThreadOutcome::Aborted(session.close()));
                    }
                    match disposition_receiver.recv() {
                        Ok(FrontendBackendSubmitDisposition::Claim) => {
                            Ok(FrontendBackendSubmitThreadOutcome::Claimed(session))
                        }
                        Ok(FrontendBackendSubmitDisposition::Abort) | Err(_) => {
                            Ok(FrontendBackendSubmitThreadOutcome::Aborted(session.close()))
                        }
                    }
                }
                Err(failure) => {
                    match ready_sender.send(FrontendBackendSubmitReady::Failed) {
                        Ok(()) => {}
                        Err(_) => {
                            // 受信owner消滅後もbackend transactionの型付き結果をthread ownerへ残す。
                        }
                    }
                    Ok(FrontendBackendSubmitThreadOutcome::Failed(failure))
                }
            }
        })?;
        Ok(Self {
            generation,
            ready,
            disposition,
            owner: Some(owner),
        })
    }

    pub fn wait(
        mut self,
        on_wait_failure: impl FnOnce(HalError),
    ) -> Result<FrontendBackendSession, FrontendBackendSubmitFailure> {
        let ready = self.ready.recv();
        if matches!(ready, Ok(FrontendBackendSubmitReady::Submitted)) {
            let _ = self
                .disposition
                .send(FrontendBackendSubmitDisposition::Claim);
        }
        let outcome = self
            .join_outcome(on_wait_failure)
            .map_err(|error| frontend_backend_submit_thread_failure(self.generation, error))?;
        match outcome {
            FrontendBackendSubmitThreadOutcome::Claimed(session) => Ok(session),
            FrontendBackendSubmitThreadOutcome::Failed(failure) => Err(failure),
            FrontendBackendSubmitThreadOutcome::Aborted(stop_result) => {
                let error = stop_result.err().unwrap_or_else(|| {
                    HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "frontend backend submitがエラーなしのabortで終了しました",
                    )
                });
                Err(frontend_backend_submit_thread_failure(
                    self.generation,
                    error,
                ))
            }
        }
    }

    pub fn wait_until(
        self,
        deadline: Instant,
        on_wait_failure: &mut dyn FnMut(HalError),
    ) -> FrontendBackendSubmitWait {
        self.wait_until_with(deadline, Self::wait_until_cleanup, on_wait_failure)
    }

    fn wait_until_with(
        mut self,
        deadline: Instant,
        wait: impl FnOnce(&Self, Option<Instant>) -> Result<bool, ThreadResultWaitFailure>,
        on_wait_failure: impl FnOnce(HalError),
    ) -> FrontendBackendSubmitWait {
        let ready = match self
            .ready
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            Ok(ready) => Some(ready),
            Err(RecvTimeoutError::Timeout) => {
                match self
                    .disposition
                    .try_send(FrontendBackendSubmitDisposition::Abort)
                {
                    Ok(()) | Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {}
                }
                return FrontendBackendSubmitWait::TimedOut(self);
            }
            Err(RecvTimeoutError::Disconnected) => None,
        };
        if matches!(ready, Some(FrontendBackendSubmitReady::Submitted)) {
            // 送信先消滅時もthread終端結果を回収する。
            let _ = self
                .disposition
                .send(FrontendBackendSubmitDisposition::Claim);
        }
        // 準備通知の種別によらず、同じ期限内にthreadの終了を確認する。
        match wait(&self, Some(deadline)) {
            Ok(true) => {}
            Ok(false) => return FrontendBackendSubmitWait::TimedOut(self),
            Err(
                ThreadResultWaitFailure::Pending(error) | ThreadResultWaitFailure::Terminal(error),
            ) => {
                return FrontendBackendSubmitWait::WaitFailed {
                    ticket: self,
                    error,
                }
            }
        }
        let error = match self.join_outcome(on_wait_failure) {
            Ok(FrontendBackendSubmitThreadOutcome::Failed(failure)) => {
                return FrontendBackendSubmitWait::Completed(Err(failure));
            }
            Ok(FrontendBackendSubmitThreadOutcome::Claimed(session))
                if matches!(ready, Some(FrontendBackendSubmitReady::Submitted)) =>
            {
                return FrontendBackendSubmitWait::Completed(Ok(session));
            }
            Ok(FrontendBackendSubmitThreadOutcome::Claimed(session)) => {
                let detail = if ready.is_some() {
                    "frontend backend submitは失敗を報告しましたがsessionを返しました"
                } else {
                    "成功後にfrontend backend submitの準備状態が切断されました"
                };
                session.close().err().unwrap_or_else(|| {
                    HalError::internal(HalInternalKind::InvariantViolation, detail)
                })
            }
            Ok(FrontendBackendSubmitThreadOutcome::Aborted(stop_result)) => {
                let detail = match ready {
                    Some(FrontendBackendSubmitReady::Submitted) => {
                        "取得後にfrontend backend submitを取り消しました"
                    }
                    Some(FrontendBackendSubmitReady::Failed) => {
                        "frontend backend submitの失敗状態が取消しへ変化しました"
                    }
                    None => "frontend backend submitの準備状態が切断されました",
                };
                stop_result.err().unwrap_or_else(|| {
                    HalError::internal(HalInternalKind::InvariantViolation, detail)
                })
            }
            Err(error) => error,
        };
        FrontendBackendSubmitWait::Completed(Err(frontend_backend_submit_thread_failure(
            self.generation,
            error,
        )))
    }

    pub(crate) fn wait_until_cleanup(
        &self,
        deadline: Option<Instant>,
    ) -> Result<bool, ThreadResultWaitFailure> {
        self.owner
            .as_ref()
            .ok_or_else(|| {
                ThreadResultWaitFailure::Terminal(HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend backend submitの後片付けownerがありません",
                ))
            })?
            .wait_until_finished(deadline)
    }

    pub(crate) fn try_complete_cleanup(
        &mut self,
        deadline: Option<Instant>,
    ) -> Result<Option<Result<(), FrontendBackendSubmitFailure>>, HalError> {
        let Some(owner) = self.owner.as_mut() else {
            return Ok(None);
        };
        let outcome = match owner.collect_if_finished_by(deadline) {
            ThreadResultPoll::Running => return Ok(None),
            ThreadResultPoll::PendingFailure(error) => return Err(error),
            ThreadResultPoll::Completed(outcome) => outcome,
        };
        self.owner = None;
        Ok(Some(frontend_backend_submit_cleanup_result(
            self.generation,
            outcome,
        )))
    }

    pub(crate) fn complete_cleanup(
        &mut self,
        on_wait_failure: impl FnOnce(HalError),
    ) -> Result<(), FrontendBackendSubmitFailure> {
        let outcome = self.join_outcome(on_wait_failure);
        frontend_backend_submit_cleanup_result(self.generation, outcome)
    }

    fn join_outcome(
        &mut self,
        on_wait_failure: impl FnOnce(HalError),
    ) -> Result<FrontendBackendSubmitThreadOutcome, HalError> {
        let owner = self.owner.take().ok_or_else(|| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "frontend backend submit ownerがありません",
            )
        })?;
        owner.join_after_stop(on_wait_failure)
    }
}

impl Drop for FrontendBackendSubmitTicket {
    fn drop(&mut self) {
        match self
            .disposition
            .try_send(FrontendBackendSubmitDisposition::Abort)
        {
            Ok(()) | Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {}
        }
        // 終了待ちや機器I/Oはしない。外側のWorkerRuntimeCleanupは結果不明の義務を
        // 隔離して保持するため、ここで結果回収権限が失われても資源を再利用しない。
    }
}

fn frontend_backend_submit_thread_failure(
    generation: u64,
    error: HalError,
) -> FrontendBackendSubmitFailure {
    FrontendBackendSubmitFailure {
        generation,
        error,
        rollback_succeeded: false,
        step: None,
        rollback_failure: None,
    }
}

fn frontend_backend_submit_cleanup_result(
    generation: u64,
    outcome: Result<FrontendBackendSubmitThreadOutcome, HalError>,
) -> Result<(), FrontendBackendSubmitFailure> {
    let result = match outcome {
        Ok(FrontendBackendSubmitThreadOutcome::Aborted(stop_result)) => stop_result,
        Ok(FrontendBackendSubmitThreadOutcome::Failed(failure)) => {
            return Err(failure);
        }
        // Claim送信後にthread終端だけが期限を超える場合、取得済みsessionは正規結果。
        // 呼出し元へ渡せなくなったsessionの物理close結果を回収結果とする。
        Ok(FrontendBackendSubmitThreadOutcome::Claimed(session)) => session.close(),
        Err(error) => Err(error),
    };
    result.map_err(|error| frontend_backend_submit_thread_failure(generation, error))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrontendLnbVoltage {
    None,
    Voltage11V,
    Voltage15V,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FrontendBackendLnbApplyPlan {
    backend: FrontendBackendKind,
    device_path: FrontendDevicePath,
    voltage: FrontendLnbVoltage,
    control_fd: FrontendControlFd,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FrontendBackendLnbApplyOutcome {
    Applied,
    Rejected(HalError),
    Indeterminate(HalError),
}

impl FrontendBackendLnbApplyPlan {
    pub fn new(
        backend: FrontendBackendKind,
        device_path: FrontendDevicePath,
        voltage: FrontendLnbVoltage,
        control_fd: FrontendControlFd,
    ) -> Self {
        Self {
            backend,
            device_path,
            voltage,
            control_fd,
        }
    }
}

trait Px4LnbApplyOps {
    fn set_extended_lnb_voltage(&mut self, voltage: i32) -> Result<(), HalError>;
    fn set_legacy_lnb_enabled(&mut self, enabled: bool, voltage: i32) -> Result<(), HalError>;
}

struct RealPx4LnbApplyOps<'a> {
    fd: i32,
    path: &'a FrontendDevicePath,
}

impl<'a> Px4LnbApplyOps for RealPx4LnbApplyOps<'a> {
    fn set_extended_lnb_voltage(&mut self, voltage: i32) -> Result<(), HalError> {
        let mut requested = voltage;
        ioctl_ptr(
            "px4",
            Some(self.path.as_path().to_path_buf()),
            self.fd,
            PTXT_SET_LNB_VOLTAGE,
            &mut requested,
            "PTXT_SET_LNB_VOLTAGE",
        )
    }

    fn set_legacy_lnb_enabled(&mut self, enabled: bool, voltage: i32) -> Result<(), HalError> {
        if enabled {
            // SAFETY: self.fdは所有中の機器FDであり、電圧値は当該ioctlの整数引数として値渡しする。
            let result = unsafe { ptx_enable_lnb_power_scalar(self.fd, voltage as _) };
            result.map(|_| ()).map_err(|errno| HalError::IoctlFailed {
                backend: "px4",
                path: Some(self.path.as_path().to_path_buf()),
                op: "PTX_ENABLE_LNB_POWER",
                errno: errno as i32,
            })
        } else {
            ioctl_noarg(
                "px4",
                Some(self.path.as_path().to_path_buf()),
                self.fd,
                PTX_DISABLE_LNB_POWER,
                "PTX_DISABLE_LNB_POWER",
            )
        }
    }
}

pub fn apply_frontend_backend_lnb_voltage_classified(
    plan: &FrontendBackendLnbApplyPlan,
) -> FrontendBackendLnbApplyOutcome {
    if plan.backend == FrontendBackendKind::Px4CharDevice {
        if let Err(error) = px4_lnb_voltage_value(plan.voltage) {
            return FrontendBackendLnbApplyOutcome::Rejected(error);
        }
        return plan.control_fd.apply_voltage(
            plan.backend,
            &plan.device_path,
            plan.voltage,
            || open_rw(&plan.device_path),
            |file| {
                let mut ops = RealPx4LnbApplyOps {
                    fd: file.as_raw_fd(),
                    path: &plan.device_path,
                };
                apply_px4_lnb_voltage_with_ops(&mut ops, plan.voltage)
            },
        );
    }
    let mode = match dvb_lnb_voltage_mode(plan.voltage) {
        Ok(mode) => mode,
        Err(error) => return FrontendBackendLnbApplyOutcome::Rejected(error),
    };
    plan.control_fd.apply_voltage(
        plan.backend,
        &plan.device_path,
        plan.voltage,
        || open_rw(&plan.device_path),
        |file| {
            ioctl_word(
                "dvb",
                Some(plan.device_path.as_path().to_path_buf()),
                file.as_raw_fd(),
                FE_SET_VOLTAGE,
                mode,
                "FE_SET_VOLTAGE",
            )
        },
    )
}

fn apply_px4_lnb_voltage_with_ops<O: Px4LnbApplyOps>(
    ops: &mut O,
    voltage: FrontendLnbVoltage,
) -> Result<(), HalError> {
    let requested_voltage = px4_lnb_voltage_value(voltage)?;
    let extended = ops.set_extended_lnb_voltage(requested_voltage);
    let should_try_legacy = match &extended {
        Ok(()) => false,
        Err(error) => px4_lnb_voltage_fallback_allowed(error),
    };
    if !should_try_legacy {
        return extended;
    }
    let legacy_request = if requested_voltage > 0 { 2 } else { 0 };
    ops.set_legacy_lnb_enabled(requested_voltage > 0, legacy_request)
}

fn px4_lnb_voltage_value(voltage: FrontendLnbVoltage) -> Result<i32, HalError> {
    match voltage {
        FrontendLnbVoltage::None => Ok(0),
        FrontendLnbVoltage::Voltage15V => Ok(15),
        FrontendLnbVoltage::Voltage11V => Err(HalError::invalid_argument(
            HalInvalidArgumentKind::NumericRange,
            "px4 LNB backendはNONEまたは15Vのみ受け付けます",
        )),
    }
}

fn px4_lnb_voltage_fallback_allowed(error: &HalError) -> bool {
    matches!(
        error,
        HalError::IoctlFailed { errno, .. }
            if *errno == ERRNO_ENOTTY || *errno == ERRNO_EINVAL || *errno == ERRNO_ENOSYS
    )
}

fn dvb_lnb_voltage_mode(voltage: FrontendLnbVoltage) -> Result<u32, HalError> {
    match voltage {
        FrontendLnbVoltage::None => Ok(SEC_VOLTAGE_OFF),
        FrontendLnbVoltage::Voltage11V => Ok(SEC_VOLTAGE_13),
        FrontendLnbVoltage::Voltage15V => Ok(SEC_VOLTAGE_18),
    }
}

fn read_backend_signal_state(
    kind: &FrontendBackendSessionKind,
    file: &File,
) -> Result<FrontendSignalState, HalError> {
    match kind {
        FrontendBackendSessionKind::Px4 { control_path } => {
            px4_signal_state_from_readback(read_px4_boolean(
                control_path,
                file.as_raw_fd(),
                PTX_GET_LOCK_STATUS,
                "PTX_GET_LOCK_STATUS",
            ))
        }
        FrontendBackendSessionKind::Dvb { frontend_path } => {
            let mut status: u32 = 0;
            ioctl_ptr(
                "dvb",
                Some(frontend_path.as_path().to_path_buf()),
                file.as_raw_fd(),
                FE_READ_STATUS,
                &mut status,
                "FE_READ_STATUS",
            )?;
            if status & FE_HAS_LOCK != 0 {
                Ok(FrontendSignalState::Locked)
            } else if status & FE_HAS_CARRIER != 0 {
                Ok(FrontendSignalState::SignalDetected)
            } else {
                Ok(FrontendSignalState::NoSignal)
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FrontendBackendRollbackSnapshot {
    previous_request: Option<FrontendTuneRequest>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BackendStreamingState {
    NotStarted,
    Started,
}

struct FrontendBackendTuneExecutor {
    partial_reception: FrontendIsdbtPartialReceptionRequirement,
    previous_request: Option<FrontendTuneRequest>,
    kind: FrontendBackendSessionKind,
    file: Arc<BackendSessionFile>,
    streaming_state: BackendStreamingState,
    initial_signal_state: FrontendSignalState,
    px4_channel_apply_result: Option<Px4ChannelApplyResult>,
}

impl FrontendBackendTuneExecutor {
    fn open(
        plan: &FrontendBackendTunePlan,
        previous_request: Option<FrontendTuneRequest>,
    ) -> Result<Self, HalError> {
        // 未束縛のplanは要求の記述に限る。選局実行では共有FDの排他を迂回しない。
        let control_fd = plan.control_fd.as_ref().ok_or_else(|| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "frontend backend選局planに共有control FDがありません",
            )
        })?;
        let file = control_fd.open_worker(plan.backend, &plan.device_path, || {
            open_rw(&plan.device_path)
        })?;
        let kind = match plan.backend {
            FrontendBackendKind::Px4CharDevice => FrontendBackendSessionKind::Px4 {
                control_path: plan.device_path.clone(),
            },
            FrontendBackendKind::LinuxDvb => FrontendBackendSessionKind::Dvb {
                frontend_path: plan.device_path.clone(),
            },
        };
        Ok(Self {
            partial_reception: plan.request.partial_reception,
            previous_request,
            kind,
            file,
            streaming_state: BackendStreamingState::NotStarted,
            initial_signal_state: FrontendSignalState::Unknown,
            px4_channel_apply_result: None,
        })
    }

    fn stop_current(&mut self) -> Result<(), HalError> {
        if self.streaming_state == BackendStreamingState::NotStarted {
            return Ok(());
        }
        let fd = self.file.as_raw_fd();
        match &self.kind {
            FrontendBackendSessionKind::Px4 { control_path } => {
                px4_streaming_ioctl(control_path, fd, PTX_STOP_STREAMING, "PTX_STOP_STREAMING")
            }
            FrontendBackendSessionKind::Dvb { frontend_path } => {
                let mut prop = DtvProperty::with_data(DTV_CLEAR, 0);
                let mut props = DtvProperties {
                    num: 1,
                    props: &mut prop as *mut DtvProperty,
                };
                ioctl_ptr(
                    "dvb",
                    Some(frontend_path.as_path().to_path_buf()),
                    fd,
                    FE_SET_PROPERTY,
                    &mut props,
                    "FE_SET_PROPERTY(DTV_CLEAR)",
                )
            }
        }?;
        self.streaming_state = BackendStreamingState::NotStarted;
        Ok(())
    }

    fn apply_system_mode_for(&self, request: &FrontendTuneRequest) -> Result<(), HalError> {
        match &self.kind {
            FrontendBackendSessionKind::Px4 { control_path } => {
                let mapped = px4::map_tune_request_to_px4(request)?;
                let fd = self.file.as_raw_fd();
                // SAFETY: fdは所有中の機器FDであり、方式値は検証済み要求から当該ioctlの整数引数へ変換する。
                let result = unsafe { ptx_set_system_mode_scalar(fd, mapped.system_code as _) };
                result.map(|_| ()).map_err(|errno| HalError::IoctlFailed {
                    backend: "px4",
                    path: Some(control_path.as_path().to_path_buf()),
                    op: "PTX_SET_SYSTEM_MODE",
                    errno: errno as i32,
                })
            }
            // DVBはdelivery-systemとchannel propertyをFE_SET_PROPERTY(DTV_TUNE)の1回のpacketとして適用する。
            FrontendBackendSessionKind::Dvb { .. } => Ok(()),
        }
    }

    fn apply_channel_for(&mut self, request: &FrontendTuneRequest) -> Result<(), HalError> {
        match &self.kind {
            FrontendBackendSessionKind::Px4 { control_path } => {
                let mapped = px4::map_tune_request_to_px4(request)?;
                let mut freq = PtxFreq {
                    freq_no: mapped.freq_no,
                    slot: mapped.slot,
                };
                let result = ioctl_ptr(
                    "px4",
                    Some(control_path.as_path().to_path_buf()),
                    self.file.as_raw_fd(),
                    PTX_SET_CHANNEL,
                    &mut freq,
                    "PTX_SET_CHANNEL",
                );
                self.px4_channel_apply_result =
                    Some(classify_px4_channel_apply_result(request.system, result)?);
                Ok(())
            }
            FrontendBackendSessionKind::Dvb { frontend_path } => {
                let normalized = dvb::normalized_tune_request_from_common(request)?;
                let pairs = dvb::tune_property_pairs(&normalized)?;
                let mut properties = pairs.to_dtv_properties();
                let mut props = DtvProperties {
                    num: properties.len() as u32,
                    props: properties.as_mut_ptr(),
                };
                ioctl_ptr(
                    "dvb",
                    Some(frontend_path.as_path().to_path_buf()),
                    self.file.as_raw_fd(),
                    FE_SET_PROPERTY,
                    &mut props,
                    "FE_SET_PROPERTY(DTV_TUNE)",
                )
            }
        }
    }

    fn start_streaming_current(&mut self) -> Result<(), HalError> {
        match &self.kind {
            FrontendBackendSessionKind::Px4 { control_path } => px4_streaming_ioctl(
                control_path,
                self.file.as_raw_fd(),
                PTX_START_STREAMING,
                "PTX_START_STREAMING",
            ),
            // DVBはFE_SET_PROPERTY(DTV_TUNE)後に配送を開始するため、ここに別のuserspace start ioctlは置かない。
            FrontendBackendSessionKind::Dvb { .. } => Ok(()),
        }?;
        self.streaming_state = BackendStreamingState::Started;
        Ok(())
    }

    fn submit_request_for_rollback(
        &mut self,
        request: &FrontendTuneRequest,
    ) -> Result<(), HalError> {
        self.apply_system_mode_for(request)?;
        self.apply_channel_for(request)?;
        // PX4のrollbackにはstreamを所有するworkerがいない。旧FDのcloseによる
        // 暗黙のSTOPに依存せず、次のworkerがLOCK後にSTARTするまで停止状態を維持する。
        match &self.kind {
            FrontendBackendSessionKind::Px4 { .. } => Ok(()),
            FrontendBackendSessionKind::Dvb { .. } => self.start_streaming_current(),
        }
    }

    fn into_session(self) -> FrontendBackendSession {
        FrontendBackendSession {
            kind: self.kind,
            file: self.file,
            initial_signal_state: self.initial_signal_state,
            partial_reception: self.partial_reception,
            px4_channel_apply_result: self.px4_channel_apply_result,
            streaming_started: AtomicBool::new(
                self.streaming_state == BackendStreamingState::Started,
            ),
            #[cfg(feature = "test-px4-session")]
            test_io: None,
        }
    }
}

impl BackendTuneOps for FrontendBackendTuneExecutor {
    type Snapshot = FrontendBackendRollbackSnapshot;

    fn capture_previous_state(&mut self) -> Result<Self::Snapshot, HalError> {
        Ok(FrontendBackendRollbackSnapshot {
            previous_request: self.previous_request.take(),
        })
    }

    fn apply_system_mode(&mut self, request: &FrontendTuneRequest) -> Result<(), HalError> {
        self.apply_system_mode_for(request)
    }

    fn apply_channel(&mut self, request: &FrontendTuneRequest) -> Result<(), HalError> {
        self.apply_channel_for(request)
    }

    fn defer_streaming_start_until_lock(&self) -> bool {
        matches!(&self.kind, FrontendBackendSessionKind::Px4 { .. })
    }

    fn start_streaming(&mut self) -> Result<(), HalError> {
        self.start_streaming_current()
    }

    fn read_initial_status(&mut self) -> Result<(), HalError> {
        self.initial_signal_state = read_backend_signal_state(&self.kind, &self.file)
            .unwrap_or(FrontendSignalState::Unknown);
        Ok(())
    }

    fn rollback_stop_streaming(&mut self) -> Result<(), HalError> {
        self.stop_current()
    }

    fn rollback_restore_previous_state(
        &mut self,
        snapshot: &Self::Snapshot,
    ) -> Result<(), HalError> {
        match snapshot.previous_request.as_ref() {
            Some(previous) => self.submit_request_for_rollback(previous),
            None => Ok(()),
        }
    }
}

pub fn run_frontend_backend_tune_worker(
    ctx: FrontendWorkerContext,
    plan: FrontendBackendTunePlan,
) -> Result<(), HalError> {
    run_frontend_backend_tune_worker_with_previous(ctx, plan, None)
}

pub fn run_frontend_backend_tune_worker_with_previous(
    ctx: FrontendWorkerContext,
    plan: FrontendBackendTunePlan,
    previous_request: Option<FrontendTuneRequest>,
) -> Result<(), HalError> {
    plan.validate_worker_generation(ctx.generation())?;
    let session = FrontendBackendSession::open_and_submit_with_previous(&plan, previous_request)?;
    while !ctx.cancel_requested() {
        ctx.wait_until(Some(
            Instant::now()
                .checked_add(Duration::from_millis(20))
                .ok_or_else(|| {
                    HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "frontendポーリング期限が上限を超えました",
                    )
                })?,
        ));
    }
    let reason = ctx.cancel_reason();
    let completion = if matches!(
        reason,
        Ok(Some(
            super::frontend_worker::FrontendWorkerCancelReason::StopRequested
        ))
    ) {
        ctx.observe_backend_stop(|| session.stop())
    } else {
        ctx.observe_backend_stop(|| session.close())
    };
    match (reason, completion) {
        (Ok(_), result) => result,
        (Err(error), Ok(())) => Err(error),
        (Err(primary), Err(cleanup)) => Err(compose_primary_cleanup_failure(
            "frontendの取消し検索とbackend後片付けの両方に失敗しました",
            primary,
            cleanup,
        )),
    }
}

fn open_rw(path: &FrontendDevicePath) -> Result<File, HalError> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(dvb::abi::O_NONBLOCK)
        .open(path.as_path())
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::PermissionDenied => HalError::PermissionDenied {
                path: path.as_path().to_path_buf(),
                detail: HalErrorDetail::new(error.to_string()),
            },
            _ => HalError::OpenFailed {
                path: path.as_path().to_path_buf(),
                detail: HalErrorDetail::new(error.to_string()),
            },
        })
}

fn ioctl_ptr<T>(
    backend: &'static str,
    path: Option<PathBuf>,
    fd: i32,
    request: u64,
    arg: &mut T,
    op: &'static str,
) -> Result<(), HalError> {
    // SAFETY: `fd` はFrontendBackendSession生成が所有し、`arg` は選択backend ABI用のC互換ioctl payloadを指す。
    let rc = unsafe { raw_ioctl_ptr(fd, request, arg) };
    if rc < 0 {
        return Err(HalError::IoctlFailed {
            backend,
            path,
            op,
            errno: last_errno(),
        });
    }
    Ok(())
}

fn read_px4_boolean(
    path: &FrontendDevicePath,
    fd: i32,
    request: u64,
    op: &'static str,
) -> Result<bool, HalError> {
    let mut value: u32 = 0;
    ioctl_ptr(
        "px4",
        Some(path.as_path().to_path_buf()),
        fd,
        request,
        &mut value,
        op,
    )?;
    decode_px4_boolean(path, op, value)
}

fn decode_px4_boolean(
    path: &FrontendDevicePath,
    op: &'static str,
    value: u32,
) -> Result<bool, HalError> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(HalError::Io {
            backend: "px4",
            operation: op,
            path: Some(path.as_path().to_path_buf()),
            errno: None,
            detail: HalErrorDetail::new(format!("ドライバーが真偽値以外を返しました: {value}")),
        }),
    }
}

fn classify_tmcc_partial_reception_read(
    result: Result<bool, HalError>,
) -> Result<FrontendTmccPartialReceptionObservation, HalError> {
    match result {
        Ok(value) => Ok(FrontendTmccPartialReceptionObservation::Available(value)),
        Err(HalError::IoctlFailed { errno, .. }) if errno == ERRNO_EAGAIN => {
            Ok(FrontendTmccPartialReceptionObservation::Pending)
        }
        Err(error) => Err(error),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Px4ChannelApplyResult {
    Applied,
    PendingUnlocked,
}

fn classify_px4_channel_apply_result(
    system: FrontendSystem,
    result: Result<(), HalError>,
) -> Result<Px4ChannelApplyResult, HalError> {
    match result {
        Ok(()) => Ok(Px4ChannelApplyResult::Applied),
        Err(HalError::IoctlFailed {
            errno: ERRNO_EAGAIN,
            ..
        }) if system == FrontendSystem::IsdbT => Ok(Px4ChannelApplyResult::PendingUnlocked),
        Err(error) => Err(error),
    }
}

fn px4_signal_state_from_readback(
    result: Result<bool, HalError>,
) -> Result<FrontendSignalState, HalError> {
    result.map(|locked| {
        if locked {
            FrontendSignalState::Locked
        } else {
            FrontendSignalState::NoSignal
        }
    })
}

fn px4_streaming_ioctl(
    path: &FrontendDevicePath,
    fd: i32,
    request: u64,
    op: &'static str,
) -> Result<(), HalError> {
    px4_streaming_ioctl_result(
        request,
        ioctl_noarg("px4", Some(path.as_path().to_path_buf()), fd, request, op),
    )
}

fn px4_streaming_ioctl_result(request: u64, result: Result<(), HalError>) -> Result<(), HalError> {
    match result {
        // px4_drvの停止済み応答だけを停止完了として扱う。STARTの同じerrnoは失敗のまま返す。
        Err(HalError::IoctlFailed {
            errno: ERRNO_EALREADY,
            ..
        }) if request == PTX_STOP_STREAMING => Ok(()),
        result => result,
    }
}

fn ioctl_noarg(
    backend: &'static str,
    path: Option<PathBuf>,
    fd: i32,
    request: u64,
    op: &'static str,
) -> Result<(), HalError> {
    // SAFETY: 選択backend ABIに対する引数なしioctlである。
    let rc = unsafe { raw_ioctl_noarg(fd, request) };
    if rc < 0 {
        return Err(HalError::IoctlFailed {
            backend,
            path,
            op,
            errno: last_errno(),
        });
    }
    Ok(())
}

fn ioctl_word(
    backend: &'static str,
    path: Option<PathBuf>,
    fd: i32,
    request: u64,
    arg: u32,
    op: &'static str,
) -> Result<(), HalError> {
    // SAFETY: 呼出元は所有中の機器FDと選択した機器ABIに対応する整数引数のioctlを渡す。
    let rc = unsafe { raw_ioctl_word(fd, request, arg) };
    if rc < 0 {
        return Err(HalError::IoctlFailed {
            backend,
            path,
            op,
            errno: last_errno(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use maleicacid_tuner_hal2_common::{FrontendStreamIdKind, FrontendSystem};
    use std::thread;

    fn fresh_tune_plan(backend: FrontendBackendKind) -> FrontendBackendTunePlan {
        let request = FrontendTuneRequest {
            system: FrontendSystem::IsdbT,
            frequency: 473_142_857,
            end_frequency: None,
            stream_id: None,
            stream_id_kind: None,
            bandwidth_hz: Some(6_000_000),
            symbol_rate: None,
            isdbt_layer_settings: Vec::new(),
            partial_reception: FrontendIsdbtPartialReceptionRequirement::Unspecified,
        };
        FrontendBackendTunePlan::new(
            FrontendRuntimeId(10),
            1,
            backend,
            FrontendDevicePath::new("/dev/null"),
            request,
        )
    }

    fn fresh_tune_executor(backend: FrontendBackendKind) -> FrontendBackendTuneExecutor {
        let plan = fresh_tune_plan(backend);
        let control = FrontendControlFd::new(plan.backend, plan.device_path.clone());
        FrontendBackendTuneExecutor::open(&plan.with_frontend_control_fd(control), None).unwrap()
    }

    #[test]
    fn unbound_public_tune_plan_cannot_open_or_submit_outside_shared_fd() {
        for backend in [
            FrontendBackendKind::LinuxDvb,
            FrontendBackendKind::Px4CharDevice,
        ] {
            let control = FrontendControlFd::new(backend, FrontendDevicePath::new("/dev/null"));
            let mut first = fresh_tune_plan(backend).with_frontend_control_fd(control.clone());
            first.frontend_id = FrontendRuntimeId(1);
            let worker = FrontendBackendTuneExecutor::open(&first, None).unwrap();
            let shared_fd = worker.file.as_raw_fd();
            // 同じnodeの他論理Frontendは、未束縛でも束縛済みでも物理open/ioctlへ進まない。
            let unbound = fresh_tune_plan(backend);
            let error =
                FrontendBackendSession::open_and_submit_with_previous_report(&unbound, None)
                    .unwrap_err();
            assert_eq!(
                error.error,
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend backend選局planに共有control FDがありません",
                )
            );
            assert_eq!(error.step, None);
            assert!(error.rollback_succeeded);
            assert_eq!(
                FrontendBackendSession::open_and_submit(
                    &unbound.clone().with_frontend_control_fd(control.clone()),
                )
                .unwrap_err(),
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend control FD already has a worker",
                )
            );
            // 独立したnodeは保持中のworkerの影響を受けず、正規のI/Oへ到達する。
            let independent_path = FrontendDevicePath::new("/dev/zero");
            let independent = FrontendControlFd::new(backend, independent_path.clone());
            let mut other = fresh_tune_plan(backend);
            other.device_path = independent_path;
            let error = FrontendBackendSession::open_and_submit_with_previous_report(
                &other.with_frontend_control_fd(independent),
                None,
            )
            .unwrap_err();
            assert!(matches!(
                error.error,
                HalError::IoctlFailed {
                    errno: ERRNO_ENOTTY,
                    ..
                }
            ));
            assert!(error.step.is_some());
            assert_eq!(shared_fd, worker.file.as_raw_fd());
            assert!(control.has_active_worker().unwrap());
            drop(worker);

            // workerが存在しない場合も、未束縛のplanがnodeを開くことはない。
            let mut missing = fresh_tune_plan(backend);
            missing.device_path = FrontendDevicePath::new("/dev/null/nonexistent");
            assert_eq!(
                FrontendBackendSession::open_and_submit(&missing).unwrap_err(),
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "frontend backend選局planに共有control FDがありません",
                )
            );
            let bound = fresh_tune_plan(backend).with_frontend_control_fd(control.clone());
            let replacement = FrontendBackendTuneExecutor::open(&bound, None).unwrap();
            assert!(control.has_active_worker().unwrap());
            drop(replacement);
            assert!(!control.has_active_worker().unwrap());
        }
    }

    #[test]
    fn frontend_control_fd_poison_keeps_typed_identity_and_count() {
        let control = FrontendControlFd::new(
            FrontendBackendKind::Px4CharDevice,
            FrontendDevicePath::new("/dev/null"),
        );
        let _ = std::panic::catch_unwind(|| {
            let _guard = control.lock().unwrap();
            panic!("inject control FD poison");
        });
        let first = control.has_active_worker().unwrap_err();
        assert!(matches!(first, HalError::LockPoisoned(p)
            if p.lock == RuntimeLockKind::FrontendControlFd && p.poison_count == 1));
        let outcome = control.apply_voltage(
            FrontendBackendKind::Px4CharDevice,
            &FrontendDevicePath::new("/dev/null"),
            FrontendLnbVoltage::Voltage15V,
            || panic!("poisoned FD must not open"),
            |_| panic!("poisoned FD must not apply"),
        );
        assert!(
            matches!(outcome, FrontendBackendLnbApplyOutcome::Rejected(HalError::LockPoisoned(p))
            if p.lock == RuntimeLockKind::FrontendControlFd && p.poison_count == 2)
        );
        assert!(matches!(
            control.open_worker(FrontendBackendKind::Px4CharDevice, &FrontendDevicePath::new("/dev/null"), || panic!("poisoned FD must not open")),
            Err(HalError::LockPoisoned(p))
                if p.lock == RuntimeLockKind::FrontendControlFd && p.poison_count == 3
        ));
    }

    #[test]
    fn shared_control_fd_rejects_mismatched_backend_or_node_before_io() {
        let path = FrontendDevicePath::new("/dev/null");
        // /dev/nullはディレクトリでないため、存在しない別nodeを確実に指定できる。
        let missing = FrontendDevicePath::new("/dev/null/other-frontend");
        for backend in [
            FrontendBackendKind::LinuxDvb,
            FrontendBackendKind::Px4CharDevice,
        ] {
            let other_backend = if backend == FrontendBackendKind::LinuxDvb {
                FrontendBackendKind::Px4CharDevice
            } else {
                FrontendBackendKind::LinuxDvb
            };
            for worker_first in [false, true] {
                let control = FrontendControlFd::new(backend, FrontendDevicePath::new("/dev/null"));
                let plan = |backend, path, voltage| {
                    FrontendBackendLnbApplyPlan::new(backend, path, voltage, control.clone())
                };
                // 未openの時点から別backend/nodeおよび生の最終成分が不正なnodeを拒否する。
                let wrong_nodes = [(backend, missing.clone()), (other_backend, path.clone())]
                    .into_iter()
                    .chain(["/", "//", "/.", "/.//.", "/.."].map(|suffix| {
                        (
                            backend,
                            FrontendDevicePath::new(format!("/dev/null{suffix}")),
                        )
                    }))
                    .collect::<Vec<_>>();
                for (wrong_backend, wrong_path) in wrong_nodes.iter().cloned() {
                    assert!(matches!(
                        apply_frontend_backend_lnb_voltage_classified(&plan(
                            wrong_backend,
                            wrong_path.clone(),
                            FrontendLnbVoltage::Voltage15V
                        )),
                        FrontendBackendLnbApplyOutcome::Rejected(HalError::Internal {
                            kind: HalInternalKind::InvariantViolation,
                            ..
                        })
                    ));
                    let mut tune =
                        fresh_tune_plan(wrong_backend).with_frontend_control_fd(control.clone());
                    tune.device_path = wrong_path;
                    assert!(matches!(
                        FrontendBackendTuneExecutor::open(&tune, None),
                        Err(HalError::Internal {
                            kind: HalInternalKind::InvariantViolation,
                            ..
                        })
                    ));
                }
                assert!(control.lock().unwrap().file.upgrade().is_none());
                let worker = if worker_first {
                    let tune = fresh_tune_plan(backend).with_frontend_control_fd(control.clone());
                    Some(FrontendBackendTuneExecutor::open(&tune, None).unwrap())
                } else {
                    None
                };
                // 実際の/dev/nullへの物理ioctlは失敗し、同じFDが結果不明として保持される。
                assert!(matches!(
                    apply_frontend_backend_lnb_voltage_classified(&plan(
                        backend,
                        path.clone(),
                        FrontendLnbVoltage::Voltage15V
                    )),
                    FrontendBackendLnbApplyOutcome::Indeterminate(HalError::IoctlFailed { .. })
                ));
                let retained = control.lock().unwrap().file.upgrade().unwrap();
                for (wrong_backend, wrong_path) in wrong_nodes {
                    assert!(matches!(
                        apply_frontend_backend_lnb_voltage_classified(&plan(
                            wrong_backend,
                            wrong_path.clone(),
                            FrontendLnbVoltage::None
                        )),
                        FrontendBackendLnbApplyOutcome::Rejected(HalError::Internal {
                            kind: HalInternalKind::InvariantViolation,
                            ..
                        })
                    ));
                    let mut tune =
                        fresh_tune_plan(wrong_backend).with_frontend_control_fd(control.clone());
                    tune.device_path = wrong_path;
                    // 給電だけがFDを保持する場合も、選局入口は同じ所有先を検査する。
                    assert!(matches!(
                        FrontendBackendTuneExecutor::open(&tune, None),
                        Err(HalError::Internal {
                            kind: HalInternalKind::InvariantViolation,
                            ..
                        })
                    ));
                    assert!(Arc::ptr_eq(
                        &retained,
                        control.lock().unwrap().retained_power.as_ref().unwrap()
                    ));
                }
                // 同じbackend/nodeは引き続き同じFDで物理操作できる。
                assert!(matches!(
                    apply_frontend_backend_lnb_voltage_classified(&plan(
                        backend,
                        path.clone(),
                        FrontendLnbVoltage::None
                    )),
                    FrontendBackendLnbApplyOutcome::Indeterminate(HalError::IoctlFailed { .. })
                ));
                drop(worker);
                let tune = fresh_tune_plan(backend).with_frontend_control_fd(control.clone());
                let session = FrontendBackendTuneExecutor::open(&tune, None)
                    .unwrap()
                    .into_session();
                assert_eq!(session.file.as_raw_fd(), retained.as_raw_fd());
                session.close().unwrap();
            }
        }
    }

    #[test]
    fn dvb_device_plan_always_applies_voltage_even_with_retained_fd() {
        let control = FrontendControlFd::new(
            FrontendBackendKind::LinuxDvb,
            FrontendDevicePath::new("/dev/null"),
        );
        let voltage = FrontendLnbVoltage::Voltage15V;
        assert_eq!(
            control.apply_voltage(
                FrontendBackendKind::LinuxDvb,
                &FrontendDevicePath::new("/dev/null"),
                voltage,
                || Ok(File::open("/dev/null").unwrap()),
                |_| Ok(()),
            ),
            FrontendBackendLnbApplyOutcome::Applied
        );
        let plan = |voltage| {
            FrontendBackendLnbApplyPlan::new(
                FrontendBackendKind::LinuxDvb,
                FrontendDevicePath::new("/dev/null"),
                voltage,
                control.clone(),
            )
        };
        let repeated = plan(voltage);
        // /dev/nullでのFE_SET_VOLTAGE拒否により、公開計画が再適用を省かないことを確認する。
        for plan in [&repeated, &plan(FrontendLnbVoltage::None), &repeated] {
            assert!(matches!(
                apply_frontend_backend_lnb_voltage_classified(plan),
                FrontendBackendLnbApplyOutcome::Indeterminate(_)
            ));
            assert!(control.has_retained_power().unwrap());
        }
        // 物理OFF成功後は給電参照を保持しない。
        assert_eq!(
            control.apply_voltage(
                FrontendBackendKind::LinuxDvb,
                &FrontendDevicePath::new("/dev/null"),
                FrontendLnbVoltage::None,
                || panic!("same canonical FD"),
                |_| Ok(()),
            ),
            FrontendBackendLnbApplyOutcome::Applied
        );
        assert!(!control.has_retained_power().unwrap());
    }

    #[test]
    fn dvb_power_control_fd_survives_idle_to_tune_and_replacement() {
        let control = FrontendControlFd::new(
            FrontendBackendKind::LinuxDvb,
            FrontendDevicePath::new("/dev/null"),
        );
        let mut opened = None;
        let mut writes = 0;
        assert_eq!(
            control.apply_voltage(
                FrontendBackendKind::LinuxDvb,
                &FrontendDevicePath::new("/dev/null"),
                FrontendLnbVoltage::Voltage15V,
                || Ok(File::open("/dev/null").unwrap()),
                |file| {
                    opened = Some(file.as_raw_fd());
                    writes += 1;
                    Ok(())
                },
            ),
            FrontendBackendLnbApplyOutcome::Applied
        );
        let plan = fresh_tune_plan(FrontendBackendKind::LinuxDvb)
            .with_frontend_control_fd(control.clone());
        // 最後の書込みFDが閉じればLinux DVBがOFFへ戻すため、workerがなくても
        // 同じopen file descriptionが生存することが電圧確定値の根拠になる。
        for _ in 0..2 {
            let session = FrontendBackendTuneExecutor::open(&plan, None)
                .unwrap()
                .into_session();
            assert_eq!(Some(session.file.as_raw_fd()), opened);
            session.close().unwrap();
            assert_eq!(
                control.lock().unwrap().file.upgrade().unwrap().as_raw_fd(),
                opened.unwrap()
            );
        }
        assert_eq!(writes, 1);
        assert_eq!(
            control.apply_voltage(
                FrontendBackendKind::LinuxDvb,
                &FrontendDevicePath::new("/dev/null"),
                FrontendLnbVoltage::None,
                || panic!("retained DVB FD disappeared"),
                |file| {
                    assert_eq!(Some(file.as_raw_fd()), opened);
                    writes += 1;
                    Ok(())
                },
            ),
            FrontendBackendLnbApplyOutcome::Applied
        );
        assert_eq!(writes, 2);
        assert!(control.lock().unwrap().file.upgrade().is_none());
    }

    #[test]
    fn px4_lnb_ioctl_failure_keeps_worker_control_fd_for_retry() {
        let control = FrontendControlFd::new(
            FrontendBackendKind::Px4CharDevice,
            FrontendDevicePath::new("/dev/null"),
        );
        let plan = fresh_tune_plan(FrontendBackendKind::Px4CharDevice)
            .with_frontend_control_fd(control.clone());
        let executor = FrontendBackendTuneExecutor::open(&plan, None).unwrap();
        let fd = executor.file.as_raw_fd();
        let lnb_plan = FrontendBackendLnbApplyPlan::new(
            FrontendBackendKind::Px4CharDevice,
            FrontendDevicePath::new("/dev/null"),
            FrontendLnbVoltage::Voltage15V,
            control.clone(),
        );
        assert!(matches!(
            apply_frontend_backend_lnb_voltage_classified(&lnb_plan),
            FrontendBackendLnbApplyOutcome::Indeterminate(HalError::IoctlFailed {
                errno: ERRNO_ENOTTY,
                ..
            })
        ));
        drop(executor);
        let next = FrontendBackendTuneExecutor::open(&plan, None).unwrap();
        assert_eq!(next.file.as_raw_fd(), fd);
    }

    #[test]
    fn px4_off_retry_does_not_accept_driver_noop_after_gpio_failure() {
        // 採用px4_device.cではON失敗時の端子フラグはfalseのまま、
        // 最後のOFF失敗時は端子フラグとカウントを更新する。
        // どちらの順序でも次の同値OFFはGPIOを書き込まず成功を返す。
        for on_succeeds in [false, true] {
            let control = FrontendControlFd::new(
                FrontendBackendKind::Px4CharDevice,
                FrontendDevicePath::new("/dev/null"),
            );
            let mut fd = None;
            let mut driver_enabled = false;
            let mut gpio_writes = 0;
            let error = HalError::IoctlFailed {
                backend: "px4",
                path: None,
                op: if on_succeeds {
                    "PTX_DISABLE_LNB_POWER"
                } else {
                    "PTX_ENABLE_LNB_POWER"
                },
                errno: 5,
            };
            assert_eq!(
                control.apply_voltage(
                    FrontendBackendKind::Px4CharDevice,
                    &FrontendDevicePath::new("/dev/null"),
                    FrontendLnbVoltage::Voltage15V,
                    || Ok(File::open("/dev/null").unwrap()),
                    |file| {
                        fd = Some(file.as_raw_fd());
                        gpio_writes += 1;
                        if on_succeeds {
                            driver_enabled = true;
                            Ok(())
                        } else {
                            Err(error.clone())
                        }
                    },
                ),
                if on_succeeds {
                    FrontendBackendLnbApplyOutcome::Applied
                } else {
                    FrontendBackendLnbApplyOutcome::Indeterminate(error.clone())
                }
            );
            assert!(control.has_retained_power().unwrap());
            assert_eq!(gpio_writes, 1);
            for _ in 0..3 {
                assert_eq!(
                    control.apply_voltage(
                        FrontendBackendKind::Px4CharDevice,
                        &FrontendDevicePath::new("/dev/null"),
                        FrontendLnbVoltage::None,
                        || panic!("OFF再要求時に制御FDを開き直してはならない"),
                        |file| {
                            assert_eq!(Some(file.as_raw_fd()), fd);
                            if driver_enabled {
                                gpio_writes += 1;
                                driver_enabled = false;
                                Err(error.clone())
                            } else {
                                Ok(())
                            }
                        },
                    ),
                    FrontendBackendLnbApplyOutcome::Indeterminate(error.clone())
                );
                assert!(control.has_retained_power().unwrap());
                assert_eq!(
                    control
                        .lock()
                        .unwrap()
                        .retained_power
                        .as_ref()
                        .map(|file| file.as_raw_fd()),
                    fd
                );
                assert_eq!(gpio_writes, if on_succeeds { 2 } else { 1 });
            }
        }
    }

    // Linux DVBは同じOFFでも実際にFE_SET_VOLTAGEを呼ぶ。driver no-opの
    // PX4固有条件を持ち込まず、I/O成功なら従来通り確定・FD解放する。
    #[test]
    fn dvb_off_retry_can_confirm_new_apply() {
        let control = FrontendControlFd::new(
            FrontendBackendKind::LinuxDvb,
            FrontendDevicePath::new("/dev/null"),
        );
        let mut writes = 0;
        for succeed in [false, true] {
            assert_eq!(
                control.apply_voltage(
                    FrontendBackendKind::LinuxDvb,
                    &FrontendDevicePath::new("/dev/null"),
                    FrontendLnbVoltage::None,
                    || Ok(File::open("/dev/null").unwrap()),
                    |_| {
                        writes += 1;
                        if succeed {
                            Ok(())
                        } else {
                            Err(HalError::Unsupported("injected OFF failure"))
                        }
                    },
                ),
                if succeed {
                    FrontendBackendLnbApplyOutcome::Applied
                } else {
                    FrontendBackendLnbApplyOutcome::Indeterminate(HalError::Unsupported(
                        "injected OFF failure",
                    ))
                }
            );
            assert_eq!(control.lock().unwrap().retained_power.is_some(), !succeed);
        }
        assert_eq!(writes, 2);
        assert!(control.lock().unwrap().file.upgrade().is_none());
    }

    #[test]
    fn px4_fixed_voltage_owns_same_fd_through_worker_replacement_and_off() {
        let control = FrontendControlFd::new(
            FrontendBackendKind::Px4CharDevice,
            FrontendDevicePath::new("/dev/null"),
        );
        let mut opened = None;
        assert_eq!(
            control.apply_voltage(
                FrontendBackendKind::Px4CharDevice,
                &FrontendDevicePath::new("/dev/null"),
                FrontendLnbVoltage::Voltage15V,
                || Ok(File::open("/dev/null").unwrap()),
                |file| {
                    opened = Some(file.as_raw_fd());
                    Ok(())
                }
            ),
            FrontendBackendLnbApplyOutcome::Applied
        );
        let plan = fresh_tune_plan(FrontendBackendKind::Px4CharDevice)
            .with_frontend_control_fd(control.clone());
        let worker = FrontendBackendTuneExecutor::open(&plan, None)
            .unwrap()
            .into_session();
        assert_eq!(Some(worker.file.as_raw_fd()), opened);
        assert!(FrontendBackendTuneExecutor::open(&plan, None).is_err());
        worker.stop().unwrap();
        worker.close().unwrap();
        let replacement = FrontendBackendTuneExecutor::open(&plan, None)
            .unwrap()
            .into_session();
        assert_eq!(Some(replacement.file.as_raw_fd()), opened);
        replacement.close().unwrap();
        assert_eq!(
            control.apply_voltage(
                FrontendBackendKind::Px4CharDevice,
                &FrontendDevicePath::new("/dev/null"),
                FrontendLnbVoltage::None,
                || panic!("off open"),
                |file| {
                    assert_eq!(Some(file.as_raw_fd()), opened);
                    Ok(())
                }
            ),
            FrontendBackendLnbApplyOutcome::Applied
        );
        assert!(control.lock().unwrap().file.upgrade().is_none());
    }

    #[test]
    fn px4_public_voltage_uses_active_worker_and_preserves_it_on_off() {
        let control = FrontendControlFd::new(
            FrontendBackendKind::Px4CharDevice,
            FrontendDevicePath::new("/dev/null"),
        );
        let worker = control
            .open_worker(
                FrontendBackendKind::Px4CharDevice,
                &FrontendDevicePath::new("/dev/null"),
                || Ok(File::open("/dev/null").unwrap()),
            )
            .unwrap();
        let mut observed = Vec::new();
        for voltage in [FrontendLnbVoltage::Voltage15V, FrontendLnbVoltage::None] {
            assert_eq!(
                control.apply_voltage(
                    FrontendBackendKind::Px4CharDevice,
                    &FrontendDevicePath::new("/dev/null"),
                    voltage,
                    || panic!("second open"),
                    |file| {
                        observed.push(file.as_raw_fd());
                        Ok(())
                    }
                ),
                FrontendBackendLnbApplyOutcome::Applied
            );
        }
        assert_eq!(observed, vec![worker.as_raw_fd(); 2]);
        assert!(control.lock().unwrap().retained_power.is_none());
        assert!(control
            .open_worker(
                FrontendBackendKind::Px4CharDevice,
                &FrontendDevicePath::new("/dev/null"),
                || panic!("concurrent open")
            )
            .is_err());
        drop(worker);
        assert!(control.lock().unwrap().file.upgrade().is_none());
    }

    #[test]
    fn px4_voltage_failures_retain_actual_fd_only_when_apply_is_indeterminate() {
        let control = FrontendControlFd::new(
            FrontendBackendKind::Px4CharDevice,
            FrontendDevicePath::new("/dev/null"),
        );
        let error = HalError::Unsupported("test physical operation failed");
        assert_eq!(
            control.apply_voltage(
                FrontendBackendKind::Px4CharDevice,
                &FrontendDevicePath::new("/dev/null"),
                FrontendLnbVoltage::Voltage15V,
                || Err(error.clone()),
                |_| panic!("cannot apply without FD")
            ),
            FrontendBackendLnbApplyOutcome::Rejected(error.clone())
        );
        assert!(control.lock().unwrap().file.upgrade().is_none());
        let mut fd = None;
        for voltage in [FrontendLnbVoltage::Voltage15V, FrontendLnbVoltage::None] {
            assert_eq!(
                control.apply_voltage(
                    FrontendBackendKind::Px4CharDevice,
                    &FrontendDevicePath::new("/dev/null"),
                    voltage,
                    || Ok(File::open("/dev/null").unwrap()),
                    |file| {
                        if let Some(first) = fd {
                            assert_eq!(file.as_raw_fd(), first);
                        }
                        fd = Some(file.as_raw_fd());
                        Err(error.clone())
                    }
                ),
                FrontendBackendLnbApplyOutcome::Indeterminate(error.clone())
            );
            assert!(control.lock().unwrap().file.upgrade().is_some());
        }
        assert_eq!(
            control.apply_voltage(
                FrontendBackendKind::Px4CharDevice,
                &FrontendDevicePath::new("/dev/null"),
                FrontendLnbVoltage::None,
                || panic!("cleanup retry open"),
                |file| {
                    assert_eq!(Some(file.as_raw_fd()), fd);
                    Ok(())
                }
            ),
            FrontendBackendLnbApplyOutcome::Indeterminate(error)
        );
        assert!(control.lock().unwrap().file.upgrade().is_some());
    }

    #[test]
    fn failed_live_pump_keeps_session_and_owner_after_terminal_collection_and_quarantine() {
        use crate::runtime::{
            FrontendLivePacketSink, FrontendLivePumpOwner, FrontendWorkerCancelReason,
            FrontendWorkerKind, FrontendWorkerRegistry, FrontendWorkerStopOutcome,
        };
        use std::io::{self, Read};
        use std::os::fd::OwnedFd;
        use std::os::unix::net::UnixStream;

        struct BlockedReader(mpsc::Receiver<()>, Option<mpsc::Sender<()>>);
        impl Read for BlockedReader {
            fn read(&mut self, _bytes: &mut [u8]) -> io::Result<usize> {
                if let Some(entered) = self.1.take() {
                    entered.send(()).unwrap();
                }
                self.0
                    .recv()
                    .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
                Ok(0)
            }
        }
        struct DiscardPackets;
        impl FrontendLivePacketSink for DiscardPackets {
            fn deliver_ts_packet(
                &mut self,
                _packet: &[u8; maleicacid_tuner_hal2_common::TS_PACKET_SIZE],
            ) -> Result<(), HalError> {
                Ok(())
            }
        }
        let (held, mut peer) = UnixStream::pair().unwrap();
        peer.set_nonblocking(true).unwrap();
        let session = FrontendBackendSession {
            kind: FrontendBackendSessionKind::Px4 {
                control_path: FrontendDevicePath::new("/dev/test-px4"),
            },
            file: Arc::new(BackendSessionFile::from(File::from(OwnedFd::from(held)))),
            initial_signal_state: FrontendSignalState::Locked,
            partial_reception: FrontendIsdbtPartialReceptionRequirement::Unspecified,
            px4_channel_apply_result: None,
            streaming_started: AtomicBool::new(true),
            #[cfg(feature = "test-px4-session")]
            test_io: None,
        };
        let (release, blocked) = mpsc::channel();
        let (entered, reading) = mpsc::channel();
        let pump = FrontendLivePumpOwner::start(
            FrontendLiveReaderDescriptor::px4_from_control_fd(
                1,
                FrontendDevicePath::new("/dev/test-px4"),
            ),
            Box::new(BlockedReader(blocked, Some(entered))),
            Box::new(DiscardPackets),
            |error| panic!("unexpected join wait failure: {error:?}"),
        )
        .unwrap();
        let progress = pump.progress();
        reading.recv_timeout(Duration::from_secs(1)).unwrap();
        let mut registry = FrontendWorkerRegistry::default();
        registry
            .start(
                FrontendRuntimeId(1),
                FrontendWorkerKind::Tune,
                7,
                move |context| {
                    context.quarantine_failed_live_pump(session, pump);
                    Err(HalError::Unsupported("STOP失敗を注入"))
                },
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        let outcome = loop {
            if let Some(result) =
                registry.take_completed(FrontendRuntimeId(1), FrontendWorkerKind::Tune)
            {
                break result;
            }
            assert!(
                Instant::now() < deadline,
                "受信が停止しなくても元workerの失敗を公開します"
            );
            thread::yield_now();
        };
        assert!(matches!(
            outcome,
            FrontendWorkerStopOutcome::Completed { result: Err(_), .. }
        ));
        assert!(registry.has_cleanup_obligations());
        assert!(registry
            .start(
                FrontendRuntimeId(1),
                FrontendWorkerKind::Tune,
                8,
                |_| Ok(())
            )
            .is_err());
        assert_eq!(
            peer.read(&mut [0]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        let outcome = registry
            .request_stop_for_join(
                FrontendRuntimeId(1),
                FrontendWorkerKind::Tune,
                FrontendWorkerCancelReason::StopRequested,
            )
            .complete();
        assert!(matches!(
            outcome,
            FrontendWorkerStopOutcome::Completed { result: Err(_), .. }
        ));
        assert!(registry.has_cleanup_obligations());
        assert_eq!(
            peer.read(&mut [0]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        while !progress.snapshot().finished {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        drop(registry);
        assert_eq!(peer.read(&mut [0]).unwrap(), 0);
    }

    #[test]
    fn fresh_tune_failure_does_not_stop_an_unstarted_stream() {
        for (backend, expected_step) in [
            (
                FrontendBackendKind::Px4CharDevice,
                BackendTuneStep::ApplySystemMode,
            ),
            (FrontendBackendKind::LinuxDvb, BackendTuneStep::ApplyChannel),
        ] {
            let mut executor = fresh_tune_executor(backend);
            let request = fresh_tune_plan(backend).request;
            // /dev/nullは機器要求をENOTTYで拒否する。不要なSTOPがあれば巻戻しも失敗する。
            let failure = apply_backend_tune(&mut executor, &request).unwrap_err();
            assert_eq!(failure.step, expected_step);
            assert!(matches!(
                failure.error,
                HalError::IoctlFailed {
                    errno: ERRNO_ENOTTY,
                    ..
                }
            ));
            assert!(failure.rollback_failure.is_none());
            assert_eq!(executor.streaming_state, BackendStreamingState::NotStarted);
        }
    }

    #[test]
    fn failed_start_does_not_arm_rollback_stop() {
        let mut executor = fresh_tune_executor(FrontendBackendKind::Px4CharDevice);
        assert!(matches!(
            executor.start_streaming(),
            Err(HalError::IoctlFailed {
                errno: ERRNO_ENOTTY,
                ..
            })
        ));
        assert_eq!(executor.streaming_state, BackendStreamingState::NotStarted);
        assert!(executor.rollback_stop_streaming().is_ok());
    }

    #[test]
    fn started_executor_attempts_stop_and_preserves_state_on_failure() {
        let mut executor = fresh_tune_executor(FrontendBackendKind::LinuxDvb);
        // DVBのStartStreaming段階には別ioctlがない。実行器の成功後の状態を検査する。
        executor.start_streaming().unwrap();
        assert_eq!(executor.streaming_state, BackendStreamingState::Started);
        assert!(matches!(
            executor.rollback_stop_streaming(),
            Err(HalError::IoctlFailed {
                op: "FE_SET_PROPERTY(DTV_CLEAR)",
                errno: ERRNO_ENOTTY,
                ..
            })
        ));
        assert_eq!(executor.streaming_state, BackendStreamingState::Started);
    }

    #[test]
    fn px4_streaming_start_is_always_deferred_to_the_worker() {
        let mut px4 = fresh_tune_executor(FrontendBackendKind::Px4CharDevice);
        px4.px4_channel_apply_result = Some(Px4ChannelApplyResult::Applied);
        assert!(px4.defer_streaming_start_until_lock());

        let dvb = fresh_tune_executor(FrontendBackendKind::LinuxDvb);
        assert!(!dvb.defer_streaming_start_until_lock());
    }

    #[test]
    fn px4_pending_result_survives_executor_commit() {
        let mut executor = fresh_tune_executor(FrontendBackendKind::Px4CharDevice);
        executor.px4_channel_apply_result = Some(Px4ChannelApplyResult::PendingUnlocked);
        let session = executor.into_session();
        assert_eq!(
            session.px4_channel_apply_result(),
            Some(Px4ChannelApplyResult::PendingUnlocked)
        );
    }

    #[test]
    fn px4_isdbt_set_channel_eagain_is_pending_but_isdbs_remains_failure() {
        let pending = HalError::IoctlFailed {
            backend: "px4",
            path: Some(PathBuf::from("/dev/px4video0")),
            op: "PTX_SET_CHANNEL",
            errno: ERRNO_EAGAIN,
        };
        assert_eq!(
            classify_px4_channel_apply_result(FrontendSystem::IsdbT, Err(pending.clone())),
            Ok(Px4ChannelApplyResult::PendingUnlocked)
        );
        assert_eq!(
            classify_px4_channel_apply_result(FrontendSystem::IsdbS, Err(pending.clone())),
            Err(pending.clone())
        );
        let other = HalError::IoctlFailed {
            backend: "px4",
            path: Some(PathBuf::from("/dev/px4video0")),
            op: "PTX_SET_CHANNEL",
            errno: ERRNO_ENOTTY,
        };
        assert_eq!(
            classify_px4_channel_apply_result(FrontendSystem::IsdbT, Err(other.clone())),
            Err(other)
        );
    }

    #[test]
    fn pending_session_starts_streaming_exactly_once_after_lock() {
        let session = FrontendBackendSession {
            kind: FrontendBackendSessionKind::Px4 {
                control_path: FrontendDevicePath::new("/dev/null"),
            },
            file: Arc::new(BackendSessionFile::from(File::open("/dev/null").unwrap())),
            initial_signal_state: FrontendSignalState::Locked,
            partial_reception: FrontendIsdbtPartialReceptionRequirement::Unspecified,
            px4_channel_apply_result: Some(Px4ChannelApplyResult::PendingUnlocked),
            streaming_started: AtomicBool::new(false),
            #[cfg(feature = "test-px4-session")]
            test_io: None,
        };
        let mut starts = 0;
        session
            .start_streaming_after_lock_with(|| {
                starts += 1;
                Ok(())
            })
            .unwrap();
        session
            .start_streaming_after_lock_with(|| {
                starts += 1;
                Ok(())
            })
            .unwrap();
        assert_eq!(starts, 1);
        assert!(session.streaming_started());
    }

    #[test]
    fn pending_session_does_not_stop_before_streaming_starts() {
        let session = FrontendBackendSession {
            kind: FrontendBackendSessionKind::Px4 {
                control_path: FrontendDevicePath::new("/dev/null"),
            },
            file: Arc::new(BackendSessionFile::from(File::open("/dev/null").unwrap())),
            initial_signal_state: FrontendSignalState::NoSignal,
            partial_reception: FrontendIsdbtPartialReceptionRequirement::Unspecified,
            px4_channel_apply_result: Some(Px4ChannelApplyResult::PendingUnlocked),
            streaming_started: AtomicBool::new(false),
            #[cfg(feature = "test-px4-session")]
            test_io: None,
        };
        assert!(session.stop().is_ok());
        assert!(!session.streaming_started());
    }

    #[test]
    fn only_px4_stop_ealready_is_idempotent_success() {
        for (request, op, errno, succeeds) in [
            (
                PTX_STOP_STREAMING,
                "PTX_STOP_STREAMING",
                ERRNO_EALREADY,
                true,
            ),
            (
                PTX_STOP_STREAMING,
                "PTX_STOP_STREAMING",
                ERRNO_ENOTTY,
                false,
            ),
            (
                PTX_STOP_STREAMING,
                "PTX_STOP_STREAMING",
                ERRNO_EINVAL,
                false,
            ),
            (
                PTX_START_STREAMING,
                "PTX_START_STREAMING",
                ERRNO_EALREADY,
                false,
            ),
        ] {
            let error = HalError::IoctlFailed {
                backend: "px4",
                path: Some(PathBuf::from("/dev/px4video0")),
                op,
                errno,
            };
            let result = px4_streaming_ioctl_result(request, Err(error.clone()));
            if succeeds {
                assert_eq!(result, Ok(()));
            } else {
                assert_eq!(result, Err(error));
            }
        }
        assert_eq!(
            px4_streaming_ioctl_result(PTX_STOP_STREAMING, Ok(())),
            Ok(())
        );
    }

    #[test]
    fn dvb_live_reader_open_failure_keeps_io_context() {
        let path = FrontendDevicePath::new("/dev/null/dvr0");
        let expected_errno = File::open(path.as_path()).unwrap_err().raw_os_error();
        let session = FrontendBackendSession {
            kind: FrontendBackendSessionKind::Dvb {
                frontend_path: FrontendDevicePath::new("/dev/null/frontend0"),
            },
            file: Arc::new(BackendSessionFile::from(File::open("/dev/null").unwrap())),
            initial_signal_state: FrontendSignalState::NoSignal,
            partial_reception: FrontendIsdbtPartialReceptionRequirement::Unspecified,
            px4_channel_apply_result: None,
            streaming_started: AtomicBool::new(false),
            #[cfg(feature = "test-px4-session")]
            test_io: None,
        };
        let descriptor = FrontendLiveReaderDescriptor::dvb_dvr_device(1, path.clone());
        let error = session.open_live_reader(&descriptor).err().unwrap();
        match error {
            HalError::Io {
                backend,
                operation,
                path: error_path,
                errno,
                ..
            } => {
                assert_eq!(backend, "dvb");
                assert_eq!(operation, "live DVR readerのopen");
                assert_eq!(error_path.as_deref(), Some(path.as_path()));
                assert!(expected_errno.is_some());
                assert_eq!(errno, expected_errno);
            }
            error => panic!("live reader openでI/O分類が失われました: {error:?}"),
        }
    }

    #[test]
    fn live_reader_keeps_control_session_until_reader_drop() {
        let backend = FrontendBackendKind::Px4CharDevice;
        let path = FrontendDevicePath::new("/dev/null");
        let control = FrontendControlFd::new(backend, path.clone());
        let session = FrontendBackendSession::open_session_for_test(
            backend,
            &control,
            File::open("/dev/null").unwrap(),
        )
        .unwrap();
        // PX4 descriptorのpathではなく、既存control FDそのものを複製する。
        let descriptor = FrontendLiveReaderDescriptor::px4_from_control_fd(
            1,
            FrontendDevicePath::new("/dev/null/maleicacid-tuner-px4"),
        );
        let mut reader = session.open_live_reader(&descriptor).unwrap();
        session.close().unwrap();
        assert!(control.has_active_worker().unwrap());
        assert!(control
            .open_worker(backend, &path, || panic!("reader retains original open"))
            .is_err());
        assert_eq!(reader.read(&mut [0_u8; 1]).unwrap(), 0);
        drop(reader);
        assert!(!control.has_active_worker().unwrap());
        assert!(control
            .open_worker(backend, &path, || Ok(File::open("/dev/null").unwrap()))
            .is_ok());
    }

    #[test]
    fn dvb_live_reader_rejects_other_adapter_and_retains_only_own_session() {
        let adapters = [
            dvb::DvbTestAdapter::new("/dev/null"),
            dvb::DvbTestAdapter::new("/dev/null"),
        ];
        for (i, adapter) in adapters.iter().enumerate() {
            std::fs::write(adapter.dvr_path(), [i as u8 + 1; 2]).unwrap();
        }
        let backend = FrontendBackendKind::LinuxDvb;
        let paths = adapters
            .each_ref()
            .map(|adapter| FrontendDevicePath::new(adapter.frontend_path()));
        let controls = paths
            .each_ref()
            .map(|path| FrontendControlFd::new(backend, path.clone()));
        for (active, other) in [(0, 1), (1, 0)] {
            let session = FrontendBackendSession::open_session_for_test(
                backend,
                &controls[active],
                File::open(paths[active].as_path()).unwrap(),
            )
            .unwrap();
            // 対向adapterは存在するため、I/Oの成功／不成功に依存して拒否しない。
            let other_reader = FrontendLiveReaderDescriptor::dvb_dvr_device(
                other as i32,
                FrontendDevicePath::new(adapters[other].dvr_path()),
            );
            assert!(matches!(
                session.open_live_reader(&other_reader),
                Err(HalError::Internal {
                    kind: HalInternalKind::InvariantViolation,
                    ..
                })
            ));
            // 同じadapterでもDVR node以外のdescriptorは拒否する。
            let wrong_node =
                FrontendLiveReaderDescriptor::dvb_dvr_device(active as i32, paths[active].clone());
            assert!(matches!(
                session.open_live_reader(&wrong_node),
                Err(HalError::Internal {
                    kind: HalInternalKind::InvariantViolation,
                    ..
                })
            ));
            let descriptor = FrontendLiveReaderDescriptor::dvb_dvr_device(
                active as i32,
                FrontendDevicePath::new(adapters[active].dvr_path()),
            );
            let mut first = session.open_live_reader(&descriptor).unwrap();
            // 同じ物理nodeの論理aliasはIDで拒否しない。
            let alias = FrontendLiveReaderDescriptor::dvb_dvr_device(
                active as i32 + 10,
                FrontendDevicePath::new(adapters[active].dvr_path()),
            );
            let mut second = session.open_live_reader(&alias).unwrap();
            session.close().unwrap();
            assert!(controls[active].has_active_worker().unwrap());
            assert!(!controls[other].has_active_worker().unwrap());
            for reader in [&mut first, &mut second] {
                let mut byte = [0_u8; 1];
                assert_eq!(reader.read(&mut byte).unwrap(), 1);
                assert_eq!(byte, [active as u8 + 1]);
            }
            drop(first);
            assert!(controls[active].has_active_worker().unwrap());
            assert!(controls[active]
                .open_worker(backend, &paths[active], || panic!(
                    "last reader retains session"
                ))
                .is_err());
            drop(second);
            assert!(!controls[active].has_active_worker().unwrap());
            assert!(!controls[other].has_active_worker().unwrap());
            assert!(controls[active]
                .open_worker(backend, &paths[active], || Ok(File::open(
                    paths[active].as_path()
                )
                .unwrap()))
                .is_ok());
        }
    }

    #[test]
    fn dvb_live_reader_requires_matching_frontend_index() {
        let adapter = dvb::DvbTestAdapter::new("/dev/null");
        let backend = FrontendBackendKind::LinuxDvb;
        let indexes = [0, 1, 10];
        for index in indexes {
            let frontend = adapter
                .frontend_path()
                .with_file_name(format!("frontend{index}"));
            if index != 0 {
                std::os::unix::fs::symlink("/dev/null", &frontend).unwrap();
            }
            std::fs::write(
                adapter.dvr_path().with_file_name(format!("dvr{index}")),
                [index as u8],
            )
            .unwrap();
        }
        for active in indexes {
            let path = FrontendDevicePath::new(
                adapter
                    .frontend_path()
                    .with_file_name(format!("frontend{active}")),
            );
            let control = FrontendControlFd::new(backend, path.clone());
            let session = FrontendBackendSession::open_session_for_test(
                backend,
                &control,
                File::open(path.as_path()).unwrap(),
            )
            .unwrap();
            for suffix in ["/", "//", "/.", "/.//.", "/.."] {
                let mut raw = adapter
                    .dvr_path()
                    .with_file_name(format!("dvr{active}"))
                    .into_os_string();
                raw.push(suffix);
                let descriptor = FrontendLiveReaderDescriptor::dvb_dvr_device(
                    active,
                    FrontendDevicePath::new(raw),
                );
                assert!(matches!(
                    session.open_live_reader(&descriptor),
                    Err(HalError::Internal {
                        kind: HalInternalKind::InvariantViolation,
                        ..
                    })
                ));
                let mut raw = path.as_path().as_os_str().to_owned();
                raw.push(suffix);
                assert_eq!(
                    dvb::dvr_path_for_frontend_path(std::path::Path::new(&raw)),
                    None
                );
            }
            for requested in indexes {
                let descriptor = FrontendLiveReaderDescriptor::dvb_dvr_device(
                    active,
                    FrontendDevicePath::new(
                        adapter.dvr_path().with_file_name(format!("dvr{requested}")),
                    ),
                );
                if active == requested {
                    let mut reader = session.open_live_reader(&descriptor).unwrap();
                    let mut byte = [0; 1];
                    assert_eq!(reader.read(&mut byte).unwrap(), 1);
                    assert_eq!(byte, [active as u8]);
                } else {
                    assert!(matches!(
                        session.open_live_reader(&descriptor),
                        Err(HalError::Internal {
                            kind: HalInternalKind::InvariantViolation,
                            ..
                        })
                    ));
                }
            }
        }
        // 有効なdvr0が存在しても、不明なfrontend番号の代替にはしない。
        for name in [
            "frontend",
            "frontendx",
            "frontend-1",
            "frontend+1",
            "frontend4294967296",
            "dvr0",
        ] {
            let path = adapter.frontend_path().with_file_name(name);
            assert_eq!(dvb::dvr_path_for_frontend_path(&path), None);
            let path = FrontendDevicePath::new(path);
            let control = FrontendControlFd::new(backend, path.clone());
            let session = FrontendBackendSession::open_session_for_test(
                backend,
                &control,
                File::open("/dev/null").unwrap(),
            )
            .unwrap();
            let descriptor = FrontendLiveReaderDescriptor::dvb_dvr_device(
                0,
                FrontendDevicePath::new(adapter.dvr_path()),
            );
            assert!(matches!(
                session.open_live_reader(&descriptor),
                Err(HalError::Internal {
                    kind: HalInternalKind::InvariantViolation,
                    ..
                })
            ));
        }
    }

    #[test]
    fn dvb_close_does_not_require_a_tune_stop_ioctl() {
        let session = FrontendBackendSession {
            kind: FrontendBackendSessionKind::Dvb {
                frontend_path: FrontendDevicePath::new("/dev/null"),
            },
            file: Arc::new(BackendSessionFile::from(File::open("/dev/null").unwrap())),
            initial_signal_state: FrontendSignalState::NoSignal,
            partial_reception: FrontendIsdbtPartialReceptionRequirement::Unspecified,
            px4_channel_apply_result: None,
            streaming_started: AtomicBool::new(false),
            #[cfg(feature = "test-px4-session")]
            test_io: None,
        };
        assert!(session.stop().is_err());
        assert!(session.close().is_ok());
    }

    #[test]
    fn pending_px4_start_failure_after_lock_keeps_streaming_unstarted() {
        let session = FrontendBackendSession {
            kind: FrontendBackendSessionKind::Px4 {
                control_path: FrontendDevicePath::new("/dev/null"),
            },
            file: Arc::new(BackendSessionFile::from(File::open("/dev/null").unwrap())),
            initial_signal_state: FrontendSignalState::Locked,
            partial_reception: FrontendIsdbtPartialReceptionRequirement::Unspecified,
            px4_channel_apply_result: Some(Px4ChannelApplyResult::PendingUnlocked),
            streaming_started: AtomicBool::new(false),
            #[cfg(feature = "test-px4-session")]
            test_io: None,
        };
        assert!(matches!(
            session.start_streaming_after_lock(),
            Err(HalError::IoctlFailed {
                op: "PTX_START_STREAMING",
                errno: ERRNO_ENOTTY,
                ..
            })
        ));
        assert!(!session.streaming_started());
        assert!(session.close().is_ok());
    }

    #[test]
    fn px4_close_retains_stream_stop_failure_after_start() {
        let session = FrontendBackendSession {
            kind: FrontendBackendSessionKind::Px4 {
                control_path: FrontendDevicePath::new("/dev/null"),
            },
            file: Arc::new(BackendSessionFile::from(File::open("/dev/null").unwrap())),
            initial_signal_state: FrontendSignalState::NoSignal,
            partial_reception: FrontendIsdbtPartialReceptionRequirement::Unspecified,
            px4_channel_apply_result: None,
            streaming_started: AtomicBool::new(true),
            #[cfg(feature = "test-px4-session")]
            test_io: None,
        };
        assert!(session.close().is_err());
    }

    #[derive(Default)]
    struct FakePx4LnbOps {
        extended_result: Option<Result<(), HalError>>,
        legacy_calls: Vec<(bool, i32)>,
    }

    impl Px4LnbApplyOps for FakePx4LnbOps {
        fn set_extended_lnb_voltage(&mut self, _voltage: i32) -> Result<(), HalError> {
            self.extended_result.take().unwrap_or(Ok(()))
        }

        fn set_legacy_lnb_enabled(&mut self, enabled: bool, voltage: i32) -> Result<(), HalError> {
            self.legacy_calls.push((enabled, voltage));
            Ok(())
        }
    }

    #[test]
    fn px4_boolean_readback_rejects_non_boolean_driver_values() {
        let path = FrontendDevicePath::new("/dev/px4video0");
        assert_eq!(decode_px4_boolean(&path, "TEST", 0), Ok(false));
        assert_eq!(decode_px4_boolean(&path, "TEST", 1), Ok(true));
        assert!(matches!(
            decode_px4_boolean(&path, "TEST", 2),
            Err(HalError::Io {
                backend: "px4",
                operation: "TEST",
                errno: None,
                ..
            })
        ));
    }

    #[test]
    fn px4_demod_lock_readback_distinguishes_unlocked_from_io_failure() {
        assert_eq!(
            px4_signal_state_from_readback(Ok(false)),
            Ok(FrontendSignalState::NoSignal)
        );
        assert_eq!(
            px4_signal_state_from_readback(Ok(true)),
            Ok(FrontendSignalState::Locked)
        );
        let failure = px4_signal_state_from_readback(Err(HalError::IoctlFailed {
            backend: "px4",
            path: None,
            op: "PTX_GET_LOCK_STATUS",
            errno: 5,
        }));
        assert!(matches!(
            failure,
            Err(HalError::IoctlFailed { errno: 5, .. })
        ));
    }

    #[test]
    fn tmcc_eagain_is_pending_and_other_ioctls_remain_failures() {
        let pending = classify_tmcc_partial_reception_read(Err(HalError::IoctlFailed {
            backend: "px4",
            path: None,
            op: "PTX_GET_TMCC_PARTIAL_RECEPTION",
            errno: ERRNO_EAGAIN,
        }));
        assert_eq!(
            pending,
            Ok(FrontendTmccPartialReceptionObservation::Pending)
        );

        for errno in [5, ERRNO_ENOTTY] {
            let failure = classify_tmcc_partial_reception_read(Err(HalError::IoctlFailed {
                backend: "px4",
                path: None,
                op: "PTX_GET_TMCC_PARTIAL_RECEPTION",
                errno,
            }));
            assert!(matches!(
                failure,
                Err(HalError::IoctlFailed {
                    errno: observed,
                    ..
                }) if observed == errno
            ));
        }
    }

    #[test]
    fn tune_plan_keeps_backend_path_and_request() {
        let request = FrontendTuneRequest {
            system: FrontendSystem::IsdbT,
            frequency: 473_142_857,
            end_frequency: None,
            stream_id: None,
            stream_id_kind: None,
            bandwidth_hz: Some(6_000_000),
            symbol_rate: None,
            isdbt_layer_settings: Vec::new(),
            partial_reception:
                maleicacid_tuner_hal2_common::FrontendIsdbtPartialReceptionRequirement::Unspecified,
        };
        let plan = FrontendBackendTunePlan::new(
            FrontendRuntimeId(7),
            41,
            FrontendBackendKind::LinuxDvb,
            FrontendDevicePath::new("/dev/dvb/adapter0/frontend0"),
            request.clone(),
        );
        assert_eq!(plan.frontend_id, FrontendRuntimeId(7));
        assert_eq!(plan.generation, 41);
        assert_eq!(plan.backend, FrontendBackendKind::LinuxDvb);
        assert_eq!(plan.device_path.display(), "/dev/dvb/adapter0/frontend0");
        assert_eq!(plan.request, request);
    }

    #[test]
    fn px4_satellite_plan_retains_stream_selector() {
        let request = FrontendTuneRequest {
            system: FrontendSystem::IsdbS,
            frequency: 1_049_480_000,
            end_frequency: None,
            stream_id: Some(0x4010),
            stream_id_kind: Some(FrontendStreamIdKind::AbsoluteStreamId),
            bandwidth_hz: None,
            symbol_rate: None,
            isdbt_layer_settings: Vec::new(),
            partial_reception:
                maleicacid_tuner_hal2_common::FrontendIsdbtPartialReceptionRequirement::Unspecified,
        };
        let plan = FrontendBackendTunePlan::new(
            FrontendRuntimeId(8),
            42,
            FrontendBackendKind::Px4CharDevice,
            FrontendDevicePath::new("/dev/px4video0"),
            request.clone(),
        );
        assert!(matches!(plan.backend, FrontendBackendKind::Px4CharDevice));
        assert_eq!(plan.request.stream_id, Some(0x4010));
    }

    #[test]
    fn tune_plan_detects_worker_generation_mismatch() {
        let request = FrontendTuneRequest {
            system: FrontendSystem::IsdbT,
            frequency: 473_142_857,
            end_frequency: None,
            stream_id: None,
            stream_id_kind: None,
            bandwidth_hz: Some(6_000_000),
            symbol_rate: None,
            isdbt_layer_settings: Vec::new(),
            partial_reception:
                maleicacid_tuner_hal2_common::FrontendIsdbtPartialReceptionRequirement::Unspecified,
        };
        let plan = FrontendBackendTunePlan::new(
            FrontendRuntimeId(9),
            55,
            FrontendBackendKind::LinuxDvb,
            FrontendDevicePath::new("/dev/dvb/adapter0/frontend0"),
            request,
        );
        assert!(plan.validate_worker_generation(55).is_ok());
        assert!(matches!(
            plan.validate_worker_generation(56),
            Err(HalError::Internal { .. })
        ));
    }

    #[test]
    fn backend_tune_failure_preserves_plan_generation() {
        let request = FrontendTuneRequest {
            system: FrontendSystem::IsdbT,
            frequency: 473_142_857,
            end_frequency: None,
            stream_id: None,
            stream_id_kind: None,
            bandwidth_hz: Some(6_000_000),
            symbol_rate: None,
            isdbt_layer_settings: Vec::new(),
            partial_reception:
                maleicacid_tuner_hal2_common::FrontendIsdbtPartialReceptionRequirement::Unspecified,
        };
        let plan = FrontendBackendTunePlan::new(
            FrontendRuntimeId(10),
            77,
            FrontendBackendKind::LinuxDvb,
            FrontendDevicePath::new("/dev/null"),
            request,
        )
        .with_frontend_control_fd(FrontendControlFd::new(
            FrontendBackendKind::LinuxDvb,
            FrontendDevicePath::new("/dev/null"),
        ));
        let failure =
            FrontendBackendSession::open_and_submit_with_previous_report(&plan, None).unwrap_err();
        assert_eq!(failure.generation, 77);
        assert!(failure.rollback_succeeded);
        assert_eq!(failure.step, Some(BackendTuneStep::ApplyChannel));
        assert!(matches!(
            failure.error,
            HalError::IoctlFailed {
                errno: ERRNO_ENOTTY,
                ..
            }
        ));
        assert!(failure.rollback_failure.is_none());
    }

    #[test]
    fn submit_failure_preserves_original_error_kind() {
        let failure = FrontendBackendSubmitFailure {
            generation: 99,
            error: HalError::IoctlFailed {
                backend: "dvb",
                path: None,
                op: "FE_SET_PROPERTY",
                errno: 5,
            },
            rollback_succeeded: false,
            step: Some(BackendTuneStep::ApplyChannel),
            rollback_failure: None,
        };
        let error = failure.into_error();
        assert!(matches!(
            error.primary_error(),
            HalError::IoctlFailed {
                backend: "dvb",
                op: "FE_SET_PROPERTY",
                errno: 5,
                ..
            }
        ));
        assert!(matches!(error, HalError::ComposedFailure { .. }));
    }

    #[test]
    fn worker_owned_submit_waits_for_delayed_result_without_caller_deadline() {
        let generation = 100;
        let expected = FrontendBackendSubmitFailure {
            generation,
            error: HalError::internal(HalInternalKind::InvariantViolation, "遅延submit失敗を模擬"),
            rollback_succeeded: true,
            step: Some(BackendTuneStep::ApplyChannel),
            rollback_failure: None,
        };
        let failure = expected.clone();
        let ticket = FrontendBackendSubmitTicket::start_with(generation, move || {
            thread::sleep(Duration::from_millis(25));
            Err(failure)
        })
        .unwrap();
        let failure = ticket
            .wait(|error| panic!("unexpected join wait failure: {error:?}"))
            .expect_err("submitは失敗する必要があります");
        assert_eq!(failure, expected);
    }

    #[test]
    fn submit_thread_panic_preserves_indeterminate_failure_for_both_wait_modes() {
        let generation = 100;
        for deadline in [None, Some(Instant::now() + Duration::from_secs(2))] {
            let ticket = FrontendBackendSubmitTicket::start_with(generation, || {
                panic!("backend submitの終了結果を失う対照試験")
            })
            .unwrap();
            let failure = match deadline {
                None => ticket
                    .wait(|error| panic!("unexpected join wait failure: {error:?}"))
                    .unwrap_err(),
                Some(deadline) => match ticket.wait_until(deadline, &mut |error| {
                    panic!("unexpected join wait failure: {error:?}")
                }) {
                    FrontendBackendSubmitWait::Completed(result) => result.unwrap_err(),
                    other => panic!("期限内の終了結果が必要です: {other:?}"),
                },
            };
            assert_eq!(
                failure,
                FrontendBackendSubmitFailure {
                    generation,
                    error: HalError::internal(
                        HalInternalKind::WorkerPanicOrJoinFailure,
                        "maleicacid-frontend-submit: thread panicked",
                    ),
                    rollback_succeeded: false,
                    step: None,
                    rollback_failure: None,
                }
            );
        }
    }

    #[test]
    fn synchronous_submit_deadline_preserves_cleanup_obligation() {
        use super::super::frontend_worker::{
            FrontendWorkerKind, FrontendWorkerRegistry, FrontendWorkerStopOutcome,
            FrontendWorkerStopPoll, FrontendWorkerSubmitWait,
        };
        for backend in [
            FrontendBackendKind::LinuxDvb,
            FrontendBackendKind::Px4CharDevice,
        ] {
            for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
                let mut registry = FrontendWorkerRegistry::default();
                let mut plan = fresh_tune_plan(backend);
                // /dev/nullはディレクトリでないため、ロック解除後のopenは必ず失敗する。
                plan.device_path = FrontendDevicePath::new("/dev/null/frontend0");
                let control = FrontendControlFd::new(backend, plan.device_path.clone());
                let plan = plan.with_frontend_control_fd(control.clone());
                let generation = plan.generation;
                let frontend_id = plan.frontend_id;
                let ticket = registry
                    .prepare_backend_submit(kind, plan.clone(), None)
                    .unwrap();
                let pending = thread::scope(|scope| {
                    let lock = control.lock().unwrap();
                    let (send, receive) = mpsc::channel();
                    let submit = scope.spawn(move || {
                        send.send(ticket.submit_until(Instant::now())).unwrap();
                    });
                    // 期限を無視する回帰でも試験自体は停止させない。
                    let result = receive.recv_timeout(Duration::from_secs(2));
                    let pending = match result {
                        Ok(Ok(FrontendWorkerSubmitWait::TimedOut(pending))) => {
                            assert_eq!(pending.worker_generation(), Some(generation));
                            assert!(registry.has_cleanup_obligations());
                            match pending.try_complete() {
                                FrontendWorkerStopPoll::Pending(pending) => Some(pending),
                                other => panic!("ロック中に回収が完了しました: {other:?}"),
                            }
                        }
                        _ => None,
                    };
                    drop(lock);
                    submit.join().unwrap();
                    pending.expect("期限内に回収票を返す必要があります")
                });
                assert!(pending
                    .wait_until_finished(Some(Instant::now() + Duration::from_secs(2)))
                    .unwrap());
                match pending.complete() {
                    FrontendWorkerStopOutcome::BackendSubmitFailed {
                        frontend_id: actual_id,
                        kind: actual_kind,
                        generation: actual_generation,
                        failure,
                    } => {
                        assert_eq!(
                            (actual_id, actual_kind, actual_generation),
                            (frontend_id, kind, generation)
                        );
                        assert_eq!(failure.generation, generation);
                        assert!(failure.rollback_succeeded);
                        assert!(failure.cleanup_result().is_ok());
                    }
                    other => panic!("機器open失敗の回収結果が必要です: {other:?}"),
                }
                assert!(!registry.has_cleanup_obligations());

                // ロックを保持しない再試行は期限内に同じopen失敗を返し、回収義務を残さない。
                let mut next_plan = plan;
                next_plan.generation = generation + 1;
                let ticket = registry
                    .prepare_backend_submit(kind, next_plan, None)
                    .unwrap();
                match ticket
                    .submit_until(Instant::now() + Duration::from_secs(2))
                    .unwrap()
                {
                    FrontendWorkerSubmitWait::Completed(Err(failure)) => {
                        assert_eq!(failure.generation, generation + 1);
                        assert!(failure.rollback_succeeded);
                    }
                    other => panic!("期限内に確定した結果が必要です: {other:?}"),
                }
                assert!(!registry.has_cleanup_obligations());
            }
        }
    }

    #[test]
    fn submit_deadline_retains_cleanup_ownership_until_thread_exit() {
        let generation = 100;
        let (resume_tx, resume_rx) = std::sync::mpsc::channel();
        let ticket = FrontendBackendSubmitTicket::start_with(generation, move || {
            resume_rx.recv().unwrap();
            Err(FrontendBackendSubmitFailure {
                generation,
                error: HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "遅延submit失敗を模擬",
                ),
                rollback_succeeded: true,
                step: None,
                rollback_failure: None,
            })
        })
        .unwrap();

        let mut ticket = match ticket
            .wait_until(Instant::now() + Duration::from_millis(1), &mut |error| {
                panic!("unexpected join wait failure: {error:?}")
            }) {
            FrontendBackendSubmitWait::TimedOut(ticket) => ticket,
            other => panic!("delayed backend submit returned before its test deadline: {other:?}"),
        };

        resume_tx.send(()).unwrap();
        assert!(ticket
            .wait_until_cleanup(Some(Instant::now() + Duration::from_secs(1)))
            .unwrap());
        let failure = ticket
            .complete_cleanup(|error| panic!("unexpected join wait failure: {error:?}"))
            .unwrap_err();
        assert_eq!(failure.generation, generation);
        assert!(failure.rollback_succeeded);
        assert!(failure.cleanup_result().is_ok());
        assert_eq!(
            failure.error,
            HalError::internal(HalInternalKind::InvariantViolation, "遅延submit失敗を模擬",)
        );
    }

    #[test]
    fn claimed_submit_after_deadline_recovers_actual_close_result() {
        use crate::{
            FrontendWorkerKind, FrontendWorkerRegistry, FrontendWorkerStopOutcome,
            FrontendWorkerStopPoll,
        };

        for poll in [false, true] {
            for close_fails in [false, true] {
                let backend = FrontendBackendKind::Px4CharDevice;
                let control = FrontendControlFd::new(backend, FrontendDevicePath::new("/dev/null"));
                let session = FrontendBackendSession::open_session_for_test(
                    backend,
                    &control,
                    File::open("/dev/null").unwrap(),
                )
                .unwrap();
                // PX4 STOPを必要とする条件では/dev/nullのioctlが確実に拒否される。
                session
                    .streaming_started
                    .store(close_fails, Ordering::Release);
                let (ready_sender, ready) = mpsc::sync_channel(1);
                ready_sender
                    .send(FrontendBackendSubmitReady::Submitted)
                    .unwrap();
                let (disposition, disposition_receiver) = mpsc::sync_channel(1);
                let (claimed_tx, claimed_rx) = mpsc::channel();
                let (release_tx, release_rx) = mpsc::channel();
                let owner = ThreadResultOwner::start("claim deadline fixture", move || {
                    assert_eq!(
                        disposition_receiver.recv().unwrap(),
                        FrontendBackendSubmitDisposition::Claim
                    );
                    claimed_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    Ok(FrontendBackendSubmitThreadOutcome::Claimed(session))
                })
                .unwrap();
                let ticket = FrontendBackendSubmitTicket {
                    generation: 101,
                    ready,
                    disposition,
                    owner: Some(owner),
                };
                let pending = match ticket
                    .wait_until(Instant::now() + Duration::from_millis(20), &mut |error| {
                        panic!("unexpected join wait failure: {error:?}")
                    }) {
                    FrontendBackendSubmitWait::TimedOut(ticket) => ticket,
                    other => panic!("Claim後のthread終了を保留: {other:?}"),
                };
                claimed_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                let mut registry = FrontendWorkerRegistry::default();
                let pending = registry.retain_backend_submit_cleanup(
                    FrontendRuntimeId(1),
                    FrontendWorkerKind::Tune,
                    101,
                    pending,
                );
                assert!(registry.has_cleanup_obligations());
                assert!(control.has_active_worker().unwrap());
                release_tx.send(()).unwrap();
                assert!(pending
                    .wait_until_finished(Some(Instant::now() + Duration::from_secs(2)))
                    .unwrap());
                let outcome = if poll {
                    match pending.try_complete() {
                        FrontendWorkerStopPoll::Completed(outcome) => outcome,
                        other => panic!("thread終端後の回収結果が必要: {other:?}"),
                    }
                } else {
                    pending.complete()
                };
                if close_fails {
                    assert!(
                        matches!(
                            outcome,
                            FrontendWorkerStopOutcome::BackendSubmitFailed {
                                failure: FrontendBackendSubmitFailure {
                                    generation: 101,
                                    rollback_succeeded: false,
                                    error: HalError::IoctlFailed {
                                        op: "PTX_STOP_STREAMING",
                                        ..
                                    },
                                    ..
                                },
                                ..
                            }
                        ),
                        "{outcome:?}"
                    );
                } else {
                    assert!(
                        matches!(
                            outcome,
                            FrontendWorkerStopOutcome::Completed {
                                generation: 101,
                                result: Ok(()),
                                cleanup_result: Ok(()),
                                ..
                            }
                        ),
                        "{outcome:?}"
                    );
                }
                assert_eq!(registry.has_cleanup_obligations(), close_fails);
                assert!(!control.has_active_worker().unwrap());
            }
        }
    }

    #[test]
    fn submit_claim_in_time_still_checks_notification_consistency() {
        let backend = FrontendBackendKind::LinuxDvb;
        let control = FrontendControlFd::new(backend, FrontendDevicePath::new("/dev/null"));
        for timed in [false, true] {
            let control = control.clone();
            let ticket = FrontendBackendSubmitTicket::start_with(101, move || {
                Ok(FrontendBackendSession::open_session_for_test(
                    backend,
                    &control,
                    File::open("/dev/null").unwrap(),
                )
                .unwrap())
            })
            .unwrap();
            let session = if timed {
                match ticket.wait_until(Instant::now() + Duration::from_secs(2), &mut |error| {
                    panic!("unexpected join wait failure: {error:?}")
                }) {
                    FrontendBackendSubmitWait::Completed(result) => result.unwrap(),
                    other => panic!("期限内に取得できませんでした: {other:?}"),
                }
            } else {
                ticket
                    .wait(|error| panic!("unexpected join wait failure: {error:?}"))
                    .unwrap()
            };
            session.close().unwrap();
        }
        assert!(!control.has_active_worker().unwrap());

        // 実threadでは成立しない通知矛盾を模擬し、不変条件の検出が残ることを確認する。
        let session = FrontendBackendSession::open_session_for_test(
            backend,
            &control,
            File::open("/dev/null").unwrap(),
        )
        .unwrap();
        let (ready_sender, ready) = mpsc::sync_channel(1);
        ready_sender
            .send(FrontendBackendSubmitReady::Failed)
            .unwrap();
        let (disposition, _) = mpsc::sync_channel(1);
        let owner = ThreadResultOwner::start("contradictory claim fixture", move || {
            Ok(FrontendBackendSubmitThreadOutcome::Claimed(session))
        })
        .unwrap();
        let ticket = FrontendBackendSubmitTicket {
            generation: 101,
            ready,
            disposition,
            owner: Some(owner),
        };
        let failure = match ticket
            .wait_until(Instant::now() + Duration::from_secs(2), &mut |error| {
                panic!("unexpected join wait failure: {error:?}")
            }) {
            FrontendBackendSubmitWait::Completed(result) => result.unwrap_err(),
            other => panic!("矛盾した終端の回収結果が必要: {other:?}"),
        };
        assert_eq!(
            failure.error,
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "frontend backend submitは失敗を報告しましたがsessionを返しました"
            )
        );
        assert!(!failure.rollback_succeeded);
        assert!(!control.has_active_worker().unwrap());
    }

    #[test]
    fn submit_until_and_cleanup_wait_for_native_tls_teardown() {
        use crate::{
            FrontendWorkerKind, FrontendWorkerRegistry, FrontendWorkerStopOutcome,
            FrontendWorkerStopPoll, FrontendWorkerSubmitWait,
        };
        use std::cell::RefCell;
        struct Teardown(mpsc::Sender<()>, mpsc::Receiver<()>);
        impl Drop for Teardown {
            fn drop(&mut self) {
                if self.0.send(()).is_ok() {
                    let _ = self.1.recv();
                }
            }
        }
        thread_local! {
            static TEARDOWN: RefCell<Option<Teardown>> = const { RefCell::new(None) };
        }
        for failed in [false, true] {
            for poll in [false, true] {
                for wait_failed in [false, true] {
                    let backend = FrontendBackendKind::LinuxDvb;
                    let control =
                        FrontendControlFd::new(backend, FrontendDevicePath::new("/dev/null"));
                    let expected = FrontendBackendSubmitFailure {
                        generation: 103,
                        error: HalError::Unsupported("submit failure before TLS teardown"),
                        rollback_succeeded: true,
                        step: Some(BackendTuneStep::ApplyChannel),
                        rollback_failure: None,
                    };
                    let wait_error = HalError::Io {
                        backend: "maleicacid-frontend-submit",
                        operation: "物理join実行thread生成",
                        path: None,
                        errno: Some(11),
                        detail: HalErrorDetail::new("join observer could not start"),
                    };
                    let (entered_tx, entered_rx) = mpsc::channel();
                    let (release_tx, release_rx) = mpsc::channel();
                    let worker_control = control.clone();
                    let failure = expected.clone();
                    let injected_error = wait_error.clone();
                    let mut registry = FrontendWorkerRegistry::default();
                    let mut plan = fresh_tune_plan(backend);
                    plan.generation = 103;
                    let frontend_id = plan.frontend_id;
                    let kind = FrontendWorkerKind::Tune;
                    let prepared = registry.prepare_backend_submit(kind, plan, None).unwrap();
                    let (returned_tx, returned_rx) = mpsc::channel();
                    let submit = thread::spawn(move || {
                        returned_tx
                            .send(prepared.submit_with(
                                Some(Instant::now() + Duration::from_millis(100)),
                                |_, _| {
                                    FrontendBackendSubmitTicket::start_with(103, move || {
                                        TEARDOWN.with(|slot| {
                                            *slot.borrow_mut() =
                                                Some(Teardown(entered_tx, release_rx))
                                        });
                                        if failed {
                                            Err(failure)
                                        } else {
                                            Ok(FrontendBackendSession::open_session_for_test(
                                                backend,
                                                &worker_control,
                                                File::open("/dev/null").unwrap(),
                                            )
                                            .unwrap())
                                        }
                                    })
                                },
                                |ticket, deadline, on_wait_failure| {
                                    if wait_failed {
                                        ticket.wait_until_with(
                                            deadline,
                                            |_, _| {
                                                Err(ThreadResultWaitFailure::Pending(
                                                    injected_error,
                                                ))
                                            },
                                            on_wait_failure,
                                        )
                                    } else {
                                        ticket.wait_until(deadline, on_wait_failure)
                                    }
                                },
                            ))
                            .unwrap();
                    });
                    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    let returned = returned_rx.recv_timeout(Duration::from_millis(500));
                    let pending = match returned {
                        Ok(Ok(FrontendWorkerSubmitWait::TimedOut(ticket))) if !wait_failed => {
                            ticket
                        }
                        Ok(Ok(FrontendWorkerSubmitWait::WaitFailed { ticket, error }))
                            if wait_failed && error == wait_error =>
                        {
                            ticket
                        }
                        other => {
                            // 負試験でもnative joinを解放し、永久待機させない。
                            release_tx.send(()).unwrap();
                            let _ = submit.join();
                            panic!("回収票または待機エラーが不正です: {other:?}");
                        }
                    };
                    submit.join().unwrap();
                    assert_eq!(pending.worker_generation(), Some(103));
                    assert!(registry.has_cleanup_obligations());
                    assert_eq!(control.has_active_worker().unwrap(), !failed);
                    let (observed_tx, observed_rx) = mpsc::channel();
                    let collector = thread::spawn(move || {
                        let pending = match pending.try_complete() {
                            FrontendWorkerStopPoll::Pending(ticket) => ticket,
                            other => panic!("TLS破棄中は回収結果がありません: {other:?}"),
                        };
                        let not_finished = !pending
                            .wait_until_finished(Some(Instant::now() + Duration::from_millis(20)))
                            .unwrap();
                        observed_tx.send(not_finished).unwrap();
                        assert!(pending
                            .wait_until_finished(Some(Instant::now() + Duration::from_secs(2)))
                            .unwrap());
                        if poll {
                            match pending.try_complete() {
                                FrontendWorkerStopPoll::Completed(outcome) => outcome,
                                other => panic!("native join完了済み: {other:?}"),
                            }
                        } else {
                            pending.complete()
                        }
                    });
                    let observed = observed_rx.recv_timeout(Duration::from_millis(500));
                    release_tx.send(()).unwrap();
                    let outcome = collector.join().unwrap();
                    assert_eq!(observed, Ok(true));
                    if failed {
                        match outcome {
                            FrontendWorkerStopOutcome::BackendSubmitFailed {
                                frontend_id: actual_id,
                                kind: actual_kind,
                                generation: 103,
                                failure,
                            } => {
                                assert_eq!((actual_id, actual_kind), (frontend_id, kind));
                                assert_eq!(failure, expected);
                            }
                            other => panic!("実submit失敗結果が必要です: {other:?}"),
                        }
                    } else {
                        assert!(matches!(
                            outcome,
                            FrontendWorkerStopOutcome::Completed {
                                frontend_id: actual_id,
                                kind: actual_kind,
                                generation: 103,
                                result: Ok(()),
                                cleanup_result: Ok(()),
                                ..
                            } if actual_id == frontend_id && actual_kind == kind
                        ));
                    }
                    assert!(!registry.has_cleanup_obligations());
                    assert!(!control.has_active_worker().unwrap());
                }
            }
        }
        // ClaimとFailedの物理終了時刻が期限前後のどちらかを、待機側の再開時刻と区別する。
        for failed in [false, true] {
            for late in [false, true] {
                let backend = FrontendBackendKind::LinuxDvb;
                let control = FrontendControlFd::new(backend, FrontendDevicePath::new("/dev/null"));
                let worker_control = control.clone();
                let failure = FrontendBackendSubmitFailure {
                    generation: 104,
                    error: HalError::Unsupported("期限前後の投入失敗"),
                    rollback_succeeded: true,
                    step: Some(BackendTuneStep::ApplyChannel),
                    rollback_failure: None,
                };
                let injected = failure.clone();
                let (entered_tx, entered_rx) = mpsc::channel();
                let (release_tx, release_rx) = mpsc::channel();
                let ticket = FrontendBackendSubmitTicket::start_with(104, move || {
                    TEARDOWN
                        .with(|slot| *slot.borrow_mut() = Some(Teardown(entered_tx, release_rx)));
                    if failed {
                        Err(injected)
                    } else {
                        Ok(FrontendBackendSession::open_session_for_test(
                            backend,
                            &worker_control,
                            File::open("/dev/null").unwrap(),
                        )
                        .unwrap())
                    }
                })
                .unwrap();
                let deadline = Instant::now() + Duration::from_millis(100);
                let outcome = ticket.wait_until_with(
                    deadline,
                    |ticket, deadline| {
                        let deadline = deadline.unwrap();
                        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                        if late {
                            thread::sleep(deadline.saturating_duration_since(Instant::now()));
                        }
                        release_tx.send(()).unwrap();
                        assert!(ticket
                            .wait_until_cleanup(Some(Instant::now() + Duration::from_secs(2)))
                            .unwrap());
                        thread::sleep(
                            deadline.saturating_duration_since(Instant::now())
                                + Duration::from_millis(5),
                        );
                        ticket.wait_until_cleanup(Some(deadline))
                    },
                    |error| panic!("回収監視失敗: {error:?}"),
                );
                match outcome {
                    FrontendBackendSubmitWait::TimedOut(mut ticket) if late => {
                        let cleanup =
                            ticket.complete_cleanup(|error| panic!("回収監視失敗: {error:?}"));
                        if failed {
                            assert_eq!(cleanup, Err(failure));
                        } else {
                            assert!(cleanup.is_ok());
                        }
                    }
                    FrontendBackendSubmitWait::Completed(result) if !late => {
                        if failed {
                            assert_eq!(result.unwrap_err(), failure);
                        } else {
                            result.unwrap().close().unwrap();
                        }
                    }
                    other => panic!("物理終了時刻による判定が不正です: {other:?}"),
                }
                assert!(!control.has_active_worker().unwrap());
            }
        }
    }

    #[test]
    fn delayed_submit_keeps_primary_and_rollback_failure_in_both_cleanup_paths() {
        for poll in [false, true] {
            let (release, wait) = mpsc::sync_channel(1);
            let expected = FrontendBackendSubmitFailure {
                generation: 101,
                error: HalError::IoctlFailed {
                    backend: "px4",
                    path: None,
                    op: "channel設定",
                    errno: 5,
                },
                rollback_succeeded: false,
                step: Some(BackendTuneStep::ApplyChannel),
                rollback_failure: Some(super::super::tune_txn::BackendTuneRollbackFailure {
                    step: super::super::tune_txn::BackendTuneRollbackStep::RollbackStopStreaming,
                    error: HalError::IoctlFailed {
                        backend: "px4",
                        path: None,
                        op: "streaming停止",
                        errno: 16,
                    },
                }),
            };
            let failure = expected.clone();
            let ticket = FrontendBackendSubmitTicket::start_with(101, move || {
                wait.recv().unwrap();
                Err(failure)
            })
            .unwrap();
            let mut ticket = match ticket.wait_until(Instant::now(), &mut |error| {
                panic!("unexpected join wait failure: {error:?}")
            }) {
                FrontendBackendSubmitWait::TimedOut(ticket) => ticket,
                _ => panic!("blockされたsubmitは時間切れになる必要があります"),
            };
            release.send(()).unwrap();
            assert!(ticket
                .wait_until_cleanup(Some(Instant::now() + Duration::from_secs(1)))
                .unwrap());
            let result = if poll {
                let deadline = Instant::now() + Duration::from_secs(1);
                loop {
                    if let Some(result) = ticket.try_complete_cleanup(None).unwrap() {
                        break result;
                    }
                    assert!(
                        Instant::now() < deadline,
                        "submitスレッドが終了しませんでした"
                    );
                    thread::yield_now();
                }
            } else {
                ticket.complete_cleanup(|error| panic!("unexpected join wait failure: {error:?}"))
            };
            let failure = result.unwrap_err();
            assert_eq!(failure, expected);
            assert!(failure.cleanup_result().is_err());
        }
    }

    #[test]
    fn lost_backend_cleanup_ticket_keeps_the_submit_owner_in_the_registry() {
        use crate::{
            FrontendWorkerCancelReason, FrontendWorkerKind, FrontendWorkerRegistry,
            FrontendWorkerStopOutcome,
        };

        let (release_tx, release_rx) = mpsc::channel();
        let ticket = FrontendBackendSubmitTicket::start_with(101, move || {
            release_rx.recv().unwrap();
            Err(FrontendBackendSubmitFailure {
                generation: 101,
                error: HalError::cleanup_failed("submit試験", "副作用前に拒否"),
                rollback_succeeded: true,
                step: None,
                rollback_failure: None,
            })
        })
        .unwrap();
        let mut registry = FrontendWorkerRegistry::default();
        let first = registry.retain_backend_submit_cleanup(
            FrontendRuntimeId(1),
            FrontendWorkerKind::Tune,
            101,
            ticket,
        );
        std::mem::forget(first);
        assert!(registry.has_cleanup_obligations());
        let next = registry.request_stop_for_join(
            FrontendRuntimeId(1),
            FrontendWorkerKind::Tune,
            FrontendWorkerCancelReason::StopRequested,
        );
        release_tx.send(()).unwrap();
        assert!(matches!(
            next.complete(),
            FrontendWorkerStopOutcome::BackendSubmitFailed {
                generation: 101,
                failure: FrontendBackendSubmitFailure {
                    rollback_succeeded: true,
                    ..
                },
                ..
            }
        ));
        assert!(!registry.has_cleanup_obligations());
    }

    #[test]
    fn failed_backend_rollback_keeps_cleanup_pending_after_join() {
        use crate::{
            FrontendWorkerCancelReason, FrontendWorkerKind, FrontendWorkerRegistry,
            FrontendWorkerStopOutcome,
        };
        let expected = FrontendBackendSubmitFailure {
            generation: 102,
            error: HalError::cleanup_failed("backend", "submit失敗"),
            rollback_succeeded: false,
            step: Some(BackendTuneStep::ApplyChannel),
            rollback_failure: Some(super::super::tune_txn::BackendTuneRollbackFailure {
                step: super::super::tune_txn::BackendTuneRollbackStep::RollbackStopStreaming,
                error: HalError::cleanup_failed("backend", "停止失敗"),
            }),
        };
        let failure = expected.clone();
        let ticket = FrontendBackendSubmitTicket::start_with(102, move || Err(failure)).unwrap();
        let mut registry = FrontendWorkerRegistry::default();
        let ticket = registry.retain_backend_submit_cleanup(
            FrontendRuntimeId(1),
            FrontendWorkerKind::Tune,
            102,
            ticket,
        );
        assert!(
            matches!(ticket.complete(), FrontendWorkerStopOutcome::BackendSubmitFailed { failure, .. } if failure == expected)
        );
        assert!(registry.has_cleanup_obligations());
        assert!(matches!(
            registry
                .request_stop_for_join(
                    FrontendRuntimeId(1),
                    FrontendWorkerKind::Tune,
                    FrontendWorkerCancelReason::StopRequested
                )
                .complete(),
            FrontendWorkerStopOutcome::StopRequestFailed {
                error: HalError::WorkerCleanupFailed {
                    kind: maleicacid_tuner_hal2_common::WorkerCleanupFailureKind::Quarantined
                },
                ..
            }
        ));
    }

    #[test]
    fn initial_status_failure_is_unknown_but_later_observation_preserves_error() {
        for (backend, backend_name, op) in [
            (FrontendBackendKind::LinuxDvb, "dvb", "FE_READ_STATUS"),
            (
                FrontendBackendKind::Px4CharDevice,
                "px4",
                "PTX_GET_LOCK_STATUS",
            ),
        ] {
            // /dev/nullの同じFDで初回と継続の実ioctl失敗を確認する。
            let mut executor = fresh_tune_executor(backend);
            executor.read_initial_status().unwrap();
            let session = executor.into_session();
            assert_eq!(session.initial_signal_state(), FrontendSignalState::Unknown);
            assert_eq!(
                session.observe_signal_state(),
                Err(HalError::IoctlFailed {
                    backend: backend_name,
                    path: Some(PathBuf::from("/dev/null")),
                    op,
                    errno: ERRNO_ENOTTY,
                })
            );
        }
    }

    #[test]
    fn px4_lnb_voltage_uses_legacy_fallback_for_old_driver_ioctl() {
        let mut ops = FakePx4LnbOps {
            extended_result: Some(Err(HalError::IoctlFailed {
                backend: "px4",
                path: None,
                op: "PTXT_SET_LNB_VOLTAGE",
                errno: ERRNO_ENOTTY,
            })),
            legacy_calls: Vec::new(),
        };

        apply_px4_lnb_voltage_with_ops(&mut ops, FrontendLnbVoltage::Voltage15V)
            .expect("legacy fallback succeeds");

        assert_eq!(ops.legacy_calls, vec![(true, 2)]);
    }

    #[test]
    fn px4_lnb_voltage_rejects_11v_before_ioctl() {
        let mut ops = FakePx4LnbOps::default();

        let error =
            apply_px4_lnb_voltage_with_ops(&mut ops, FrontendLnbVoltage::Voltage11V).unwrap_err();

        assert!(matches!(error, HalError::InvalidArgument { .. }));
        assert!(ops.legacy_calls.is_empty());
    }

    #[test]
    fn dvb_lnb_voltage_maps_fixed_profile_modes() {
        assert_eq!(
            dvb_lnb_voltage_mode(FrontendLnbVoltage::None).unwrap(),
            SEC_VOLTAGE_OFF
        );
        assert_eq!(
            dvb_lnb_voltage_mode(FrontendLnbVoltage::Voltage11V).unwrap(),
            SEC_VOLTAGE_13
        );
        assert_eq!(
            dvb_lnb_voltage_mode(FrontendLnbVoltage::Voltage15V).unwrap(),
            SEC_VOLTAGE_18
        );
    }
}
