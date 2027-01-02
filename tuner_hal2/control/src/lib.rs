use maleicacid_tuner_hal2_common::WorkerCleanupFailureKind;
use maleicacid_tuner_hal2_common::{PoisonTrackedMutex, RuntimeLockKind};

pub const WORKER_REAPER_WAIT_POLL_MS: u64 = 10;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorkerRuntimeOwnerFailure {
    ThreadPanic,
    JoinFailure,
    JoinObserverStartFailure { errno: Option<i32> },
    JoinObserverHandoffFailure,
    ResultLockPoison,
    CompletionLockPoison,
    MissingReport,
    ResultAlreadyCollected,
}

impl WorkerRuntimeOwnerFailure {
    pub fn is_pending_observer_failure(self) -> bool {
        matches!(
            self,
            Self::JoinObserverStartFailure { .. } | Self::JoinObserverHandoffFailure
        )
    }

    pub fn into_hal(self, owner: &'static str) -> maleicacid_tuner_hal2_common::HalError {
        use maleicacid_tuner_hal2_common::{
            HalError, HalErrorDetail, HalInternalKind, WorkerLockKind,
        };
        match self {
            Self::ThreadPanic => HalError::internal(
                HalInternalKind::WorkerPanicOrJoinFailure,
                format!("{owner}: thread panicked"),
            ),
            Self::JoinFailure => HalError::internal(
                HalInternalKind::WorkerPanicOrJoinFailure,
                format!("{owner}: thread join failed"),
            ),
            Self::JoinObserverStartFailure { errno } => HalError::Io {
                backend: owner,
                operation: "物理join実行thread生成",
                path: None,
                errno,
                detail: HalErrorDetail::new("join observer could not start"),
            },
            Self::ResultLockPoison => HalError::WorkerLockPoisoned {
                owner,
                lock: WorkerLockKind::Result,
            },
            Self::CompletionLockPoison => HalError::WorkerLockPoisoned {
                owner,
                lock: WorkerLockKind::Completion,
            },
            Self::MissingReport => HalError::internal(
                HalInternalKind::InvariantViolation,
                format!("{owner}: finished without report"),
            ),
            Self::ResultAlreadyCollected => HalError::internal(
                HalInternalKind::InvariantViolation,
                format!("{owner}: thread result already collected"),
            ),
            Self::JoinObserverHandoffFailure => HalError::internal(
                HalInternalKind::InvariantViolation,
                format!("{owner}: physical join handoff failed"),
            ),
        }
    }

    pub fn into_terminal_result<T>(self, owner: &'static str) -> WorkerTerminalResult<T> {
        match self {
            Self::ThreadPanic | Self::JoinFailure => WorkerTerminalResult::PanicOrJoinFailure,
            _ => WorkerTerminalResult::RuntimeFailure(self.into_hal(owner)),
        }
    }
}

pub enum WorkerRuntimePoll<T, E> {
    Running,
    PendingFailure(WorkerRuntimeOwnerFailure),
    Completed(Result<T, E>),
    OwnerFailure(WorkerRuntimeOwnerFailure),
}

/// 未完後片付け義務はこの従属保管値に残し、実行権限へ移動しない。
#[derive(Debug)]
pub struct WorkerRuntimeCleanup<T> {
    state: std::sync::Arc<std::sync::Mutex<WorkerCleanupState<T>>>,
}

#[derive(Debug)]
struct WorkerCleanupState<T> {
    attempt: u64,
    phase: WorkerCleanupPhase<T>,
}

#[derive(Debug)]
enum WorkerCleanupPhase<T> {
    Ready(T),
    Executing,
    Quarantined(T),
    Completed,
}

enum WorkerCleanupDisposition {
    Pending,
    Quarantined,
    Completed,
}

#[derive(Debug)]
#[must_use = "後片付け権限は実行するか、管理主体から再発行する必要があります"]
pub struct WorkerCleanupAuthority<T> {
    state: std::sync::Arc<std::sync::Mutex<WorkerCleanupState<T>>>,
    attempt: u64,
}

pub enum WorkerCleanupProgress<R> {
    Pending,
    Quarantined(R),
    Completed(R),
}

pub enum WorkerCleanupRun<T, R> {
    Pending(WorkerCleanupAuthority<T>),
    Completed(R),
}

fn cleanup_authority_error(
    kind: WorkerCleanupFailureKind,
) -> maleicacid_tuner_hal2_common::HalError {
    maleicacid_tuner_hal2_common::HalError::WorkerCleanupFailed { kind }
}

fn lock_cleanup_state<T>(
    state: &std::sync::Mutex<WorkerCleanupState<T>>,
) -> Result<std::sync::MutexGuard<'_, WorkerCleanupState<T>>, maleicacid_tuner_hal2_common::HalError>
{
    // 保管状態の短い排他と物理実行中のphaseは別。外部処理・終了待ちはこのロック外で行う。
    state
        .lock()
        .map_err(|_| cleanup_authority_error(WorkerCleanupFailureKind::StatePoisoned))
}

impl<T> WorkerCleanupState<T> {
    fn ensure_ready(&self) -> Result<(), maleicacid_tuner_hal2_common::HalError> {
        match &self.phase {
            WorkerCleanupPhase::Ready(_) => Ok(()),
            WorkerCleanupPhase::Executing => {
                Err(cleanup_authority_error(WorkerCleanupFailureKind::Executing))
            }
            WorkerCleanupPhase::Quarantined(_) => Err(cleanup_authority_error(
                WorkerCleanupFailureKind::Quarantined,
            )),
            WorkerCleanupPhase::Completed => {
                Err(cleanup_authority_error(WorkerCleanupFailureKind::Completed))
            }
        }
    }
}

impl<T> WorkerRuntimeCleanup<T> {
    pub fn is_pending(&self) -> bool {
        match self.state.try_lock() {
            Ok(state) => !matches!(state.phase, WorkerCleanupPhase::Completed),
            Err(_) => true,
        }
    }

    pub fn issue(
        &self,
    ) -> Result<WorkerCleanupAuthority<T>, maleicacid_tuner_hal2_common::HalError> {
        let mut state = lock_cleanup_state(&self.state)?;
        state.ensure_ready()?;
        state.attempt = state
            .attempt
            .checked_add(1)
            .ok_or_else(|| cleanup_authority_error(WorkerCleanupFailureKind::AttemptExhausted))?;
        Ok(WorkerCleanupAuthority {
            state: std::sync::Arc::clone(&self.state),
            attempt: state.attempt,
        })
    }

    /// この保管値から現在発行中の同一の一回実行権限かを判定する。
    ///
    /// 値の内容や世代番号を外部へ公開せず、準備済み値をその消費主体へ
    /// 移管するときの型付き同一性確認だけに使用する。
    pub fn owns_current_authority(
        &self,
        authority: &WorkerCleanupAuthority<T>,
    ) -> Result<bool, maleicacid_tuner_hal2_common::HalError> {
        if !std::sync::Arc::ptr_eq(&self.state, &authority.state) {
            return Ok(false);
        }
        let state = lock_cleanup_state(&self.state)?;
        Ok(state.attempt == authority.attempt
            && matches!(state.phase, WorkerCleanupPhase::Ready(_)))
    }
}

impl<T> WorkerCleanupAuthority<T> {
    fn with_value<R>(
        &self,
        execute: impl FnOnce(&mut T) -> (R, WorkerCleanupDisposition),
    ) -> Result<R, maleicacid_tuner_hal2_common::HalError> {
        let mut value = {
            let mut state = lock_cleanup_state(&self.state)?;
            if state.attempt != self.attempt {
                return Err(cleanup_authority_error(
                    WorkerCleanupFailureKind::Superseded,
                ));
            }
            state.ensure_ready()?;
            match std::mem::replace(&mut state.phase, WorkerCleanupPhase::Executing) {
                WorkerCleanupPhase::Ready(value) => value,
                phase => {
                    state.phase = phase;
                    return Err(cleanup_authority_error(WorkerCleanupFailureKind::Executing));
                }
            }
        };
        // 実行中の義務と試行番号は正本に残す。外部処理・待機中はロックを保持しない。
        let outcome =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| execute(&mut value)));
        let mut state = lock_cleanup_state(&self.state)?;
        if state.attempt != self.attempt || !matches!(state.phase, WorkerCleanupPhase::Executing) {
            return Err(cleanup_authority_error(
                WorkerCleanupFailureKind::Superseded,
            ));
        }
        match outcome {
            Ok((result, disposition)) => {
                state.phase = match disposition {
                    WorkerCleanupDisposition::Pending => WorkerCleanupPhase::Ready(value),
                    WorkerCleanupDisposition::Quarantined => WorkerCleanupPhase::Quarantined(value),
                    WorkerCleanupDisposition::Completed => WorkerCleanupPhase::Completed,
                };
                drop(state);
                Ok(result)
            }
            Err(payload) => {
                state.phase = WorkerCleanupPhase::Quarantined(value);
                drop(state);
                drop(payload);
                Err(cleanup_authority_error(
                    WorkerCleanupFailureKind::Interrupted,
                ))
            }
        }
    }

    pub fn inspect<R>(
        &self,
        inspect: impl FnOnce(&T) -> R,
    ) -> Result<R, maleicacid_tuner_hal2_common::HalError> {
        self.with_value(|value| (inspect(value), WorkerCleanupDisposition::Pending))
    }

    pub fn execute<R>(
        self,
        execute: impl FnOnce(&mut T) -> WorkerCleanupProgress<R>,
    ) -> Result<WorkerCleanupRun<T, R>, maleicacid_tuner_hal2_common::HalError> {
        let progress = self.with_value(|value| {
            let progress = execute(value);
            let disposition = match &progress {
                WorkerCleanupProgress::Pending => WorkerCleanupDisposition::Pending,
                WorkerCleanupProgress::Quarantined(_) => WorkerCleanupDisposition::Quarantined,
                WorkerCleanupProgress::Completed(_) => WorkerCleanupDisposition::Completed,
            };
            (progress, disposition)
        })?;
        match progress {
            WorkerCleanupProgress::Completed(result)
            | WorkerCleanupProgress::Quarantined(result) => Ok(WorkerCleanupRun::Completed(result)),
            WorkerCleanupProgress::Pending => Ok(WorkerCleanupRun::Pending(self)),
        }
    }
}

// 本体結果の通知とnative joinの完了は別の事実。TLS破棄中もJoiningを維持する。
#[derive(Clone, Copy)]
struct WorkerJoinCompletion {
    result: Result<(), WorkerRuntimeOwnerFailure>,
    finished_at: std::time::Instant,
}

enum WorkerJoinState {
    Starting,
    Ready(std::thread::JoinHandle<()>),
    Joining,
    Joined(WorkerJoinCompletion),
}

type WorkerJoinCallback = Box<
    dyn FnOnce(Result<(), WorkerRuntimeOwnerFailure>, Option<WorkerRuntimeOwnerFailure>) + Send,
>;

struct WorkerJoin {
    state: WorkerJoinState,
    auto_observer_attempted: bool,
    pending_failure: Option<WorkerRuntimeOwnerFailure>,
    deferred: Option<WorkerJoinCallback>,
}

// 物理joinの成否・時刻はstateだけが所有する。容量1の通知は状態の再照会を促すだけ。
struct WorkerJoinShared {
    state: std::sync::Mutex<WorkerJoin>,
    changed: std::sync::Condvar,
    notification_sender: std::sync::mpsc::SyncSender<()>,
    notification_receiver: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}

type SharedWorkerJoin = std::sync::Arc<WorkerJoinShared>;

impl WorkerJoinShared {
    fn new(state: WorkerJoin) -> Self {
        let (notification_sender, notification_receiver) = std::sync::mpsc::sync_channel(1);
        Self {
            state: std::sync::Mutex::new(state),
            changed: std::sync::Condvar::new(),
            notification_sender,
            notification_receiver: std::sync::Mutex::new(notification_receiver),
        }
    }

    // 受信権は期限付きの実待機だけが取得する。他の待機者やjoin状態のロックを待たない。
    fn try_notification_receiver(
        &self,
    ) -> Result<
        Option<std::sync::MutexGuard<'_, std::sync::mpsc::Receiver<()>>>,
        WorkerRuntimeOwnerFailure,
    > {
        match self.notification_receiver.try_lock() {
            Ok(receiver) => Ok(Some(receiver)),
            Err(std::sync::TryLockError::WouldBlock) => Ok(None),
            Err(std::sync::TryLockError::Poisoned(_)) => {
                Err(WorkerRuntimeOwnerFailure::CompletionLockPoison)
            }
        }
    }

    // 通知が既に保留中なら追加不要。送受信端は同じownerにあるので切断は発生しない。
    // 受信権の保持中でも送信側は待たず、物理join結果を通知の成否で置換しない。
    fn notify(&self) {
        let _ = self.notification_sender.try_send(());
    }
}

fn native_join(handle: std::thread::JoinHandle<()>) -> Result<(), WorkerRuntimeOwnerFailure> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handle.join())) {
        Ok(Ok(())) => Ok(()),
        _ => Err(WorkerRuntimeOwnerFailure::JoinFailure),
    }
}

fn publish_native_join(join: &SharedWorkerJoin, result: Result<(), WorkerRuntimeOwnerFailure>) {
    // joinの実終了観測時刻を、状態ロックの取得待ちより先に確定する。
    let finished_at = std::time::Instant::now();
    let callback = match join.state.lock() {
        Ok(mut state) => {
            state.state = WorkerJoinState::Joined(WorkerJoinCompletion {
                result,
                finished_at,
            });
            state
                .deferred
                .take()
                .map(|callback| (callback, state.pending_failure.take()))
        }
        Err(_) => None,
    };
    join.changed.notify_all();
    join.notify();
    if let Some((callback, failure)) = callback {
        callback(result, failure);
    }
}

// native handleを失わないよう、起動成功後に一回だけ移管する。
// testでは実際のspawn入口だけを置換し、同じownership移管を検証できる。
fn start_join_observer_with(
    join: &SharedWorkerJoin,
    state: &mut WorkerJoin,
    spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<std::thread::JoinHandle<()>>,
) -> Result<(), WorkerRuntimeOwnerFailure> {
    if !matches!(state.state, WorkerJoinState::Ready(_)) {
        return Ok(());
    }
    let target = std::sync::Arc::clone(join);
    let (sender, receiver) = std::sync::mpsc::sync_channel::<std::thread::JoinHandle<()>>(1);
    let observer = spawn(Box::new(move || {
        let Ok(handle) = receiver.recv() else { return };
        publish_native_join(&target, native_join(handle));
    }))
    .map_err(
        |error| WorkerRuntimeOwnerFailure::JoinObserverStartFailure {
            errno: error.raw_os_error(),
        },
    );
    let observer = match observer {
        Ok(observer) => observer,
        Err(error) => {
            state.pending_failure.get_or_insert(error);
            return Err(error);
        }
    };
    drop(observer);
    let WorkerJoinState::Ready(handle) =
        std::mem::replace(&mut state.state, WorkerJoinState::Joining)
    else {
        return Err(WorkerRuntimeOwnerFailure::ResultAlreadyCollected);
    };
    if let Err(error) = sender.send(handle) {
        let failure = WorkerRuntimeOwnerFailure::JoinObserverHandoffFailure;
        state.state = WorkerJoinState::Ready(error.0);
        state.pending_failure.get_or_insert(failure);
        return Err(failure);
    }
    Ok(())
}

fn start_join_observer(
    join: &SharedWorkerJoin,
    state: &mut WorkerJoin,
) -> Result<(), WorkerRuntimeOwnerFailure> {
    start_join_observer_with(join, state, |run| {
        std::thread::Builder::new()
            .name("worker-physical-join".into())
            .spawn(run)
    })
}

// 本体終了を契機として自動投入する。先頭票の待機中に後続票が終わっても
// 期限直前の再照会までnative joinを遅らせない。
fn start_join_observer_after_body_completion(
    join: &SharedWorkerJoin,
    start_observer: impl FnOnce(
        &SharedWorkerJoin,
        &mut WorkerJoin,
    ) -> Result<(), WorkerRuntimeOwnerFailure>,
) {
    let Ok(mut state) = join.state.lock() else {
        return;
    };
    while matches!(state.state, WorkerJoinState::Starting) {
        let Ok(next) = join.changed.wait(state) else {
            return;
        };
        state = next;
    }
    state.auto_observer_attempted = true;
    let prior = state.pending_failure;
    if let Err(error) = start_observer(join, &mut state) {
        // Drop移管済みの場合は再試行の呼出元がない。原因を既存通知先へ渡す。
        let callback = state.deferred.take();
        if callback.is_some() {
            state.pending_failure = None;
        }
        drop(state);
        join.notify();
        if let Some(callback) = callback {
            callback(Err(error), prior);
        }
    }
}

/// `WorkerRuntime`だけが発行するopaqueな物理result/join権限。
/// 独自generation、retry policy、reaper registry、domain stateは所有しない。
pub struct WorkerHandle<T, E> {
    result: std::sync::Arc<std::sync::Mutex<Option<Result<T, E>>>>,
    owner_failure: std::sync::Arc<std::sync::Mutex<Option<WorkerRuntimeOwnerFailure>>>,
    completion: std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    join: SharedWorkerJoin,
    collected: bool,
    context: WorkerContext,
}

impl<T, E> WorkerHandle<T, E> {
    fn start(
        name: String,
        run: impl FnOnce(WorkerContext) -> Result<T, E> + Send + 'static,
    ) -> std::io::Result<Self>
    where
        T: Send + 'static,
        E: Send + 'static,
    {
        Self::start_with_context(name, run, WorkerContext::new(), || {})
    }

    fn start_with_context(
        name: String,
        run: impl FnOnce(WorkerContext) -> Result<T, E> + Send + 'static,
        context: WorkerContext,
        body_completion_signal: impl FnOnce() + Send + 'static,
    ) -> std::io::Result<Self>
    where
        T: Send + 'static,
        E: Send + 'static,
    {
        Self::start_with_context_and_observer(name, run, context, body_completion_signal, |join| {
            start_join_observer_after_body_completion(join, start_join_observer)
        })
    }

    fn start_with_context_and_observer(
        name: String,
        run: impl FnOnce(WorkerContext) -> Result<T, E> + Send + 'static,
        context: WorkerContext,
        body_completion_signal: impl FnOnce() + Send + 'static,
        start_observer: impl FnOnce(&SharedWorkerJoin) + Send + 'static,
    ) -> std::io::Result<Self>
    where
        T: Send + 'static,
        E: Send + 'static,
    {
        let thread_context = context.clone();
        let result = std::sync::Arc::new(std::sync::Mutex::new(None));
        let owner_failure = std::sync::Arc::new(std::sync::Mutex::new(None));
        let completion =
            std::sync::Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
        let result_for_thread = std::sync::Arc::clone(&result);
        let failure_for_thread = std::sync::Arc::clone(&owner_failure);
        let completion_for_thread = std::sync::Arc::clone(&completion);
        let join = std::sync::Arc::new(WorkerJoinShared::new(WorkerJoin {
            state: WorkerJoinState::Starting,
            auto_observer_attempted: false,
            pending_failure: None,
            deferred: None,
        }));
        let join_for_thread = std::sync::Arc::clone(&join);
        let native = std::thread::Builder::new().name(name).spawn(move || {
            thread_context.wake.bind_current_thread();
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run(thread_context.clone())
            }));
            thread_context.wake.close();
            match outcome {
                Ok(outcome) => match result_for_thread.lock() {
                    Ok(mut slot) => *slot = Some(outcome),
                    Err(_) => {
                        if let Ok(mut failure) = failure_for_thread.lock() {
                            *failure = Some(WorkerRuntimeOwnerFailure::ResultLockPoison);
                        }
                    }
                },
                Err(_) => {
                    if let Ok(mut failure) = failure_for_thread.lock() {
                        *failure = Some(WorkerRuntimeOwnerFailure::ThreadPanic);
                    }
                }
            }
            let (completed, wake) = &*completion_for_thread;
            match completed.lock() {
                Ok(mut completed) => {
                    *completed = true;
                    wake.notify_all();
                }
                Err(_) => {
                    if let Ok(mut failure) = failure_for_thread.lock() {
                        *failure = Some(WorkerRuntimeOwnerFailure::CompletionLockPoison);
                    }
                    wake.notify_all();
                }
            }
            start_observer(&join_for_thread);
            body_completion_signal();
        })?;
        {
            // native handleの発行と初期登録の間は外部公開されない。
            let mut state = join
                .state
                .lock()
                .map_err(|_| std::io::Error::other("worker join state poisoned at start"))?;
            state.state = WorkerJoinState::Ready(native);
            join.changed.notify_all();
        }
        Ok(Self {
            result,
            owner_failure,
            completion,
            join,
            collected: false,
            context,
        })
    }

    fn poll_joined(
        &self,
        deadline: Option<std::time::Instant>,
        body_completed: bool,
    ) -> Result<Option<WorkerJoinCompletion>, WorkerRuntimeOwnerFailure> {
        // pollは期限指定の有無によらず他票の照会を妨げない。
        let mut state = match self.join.state.try_lock() {
            Ok(state) => state,
            Err(std::sync::TryLockError::WouldBlock) => return Ok(None),
            Err(std::sync::TryLockError::Poisoned(_)) => {
                return Err(WorkerRuntimeOwnerFailure::CompletionLockPoison)
            }
        };
        if !body_completed {
            return Ok(None);
        }
        if let Some(failure) = state.pending_failure.take() {
            return Err(failure);
        }
        if deadline.map_or(true, |deadline| std::time::Instant::now() < deadline) {
            if let Err(error) = start_join_observer(&self.join, &mut state) {
                state.pending_failure = None;
                return Err(error);
            }
        }
        match state.state {
            WorkerJoinState::Joined(completion) => Ok(Some(completion)),
            _ => Ok(None),
        }
    }

    pub fn collect_if_finished(&mut self) -> WorkerRuntimePoll<T, E> {
        self.collect_if_finished_by(None)
    }

    pub fn collect_if_finished_by(
        &mut self,
        deadline: Option<std::time::Instant>,
    ) -> WorkerRuntimePoll<T, E> {
        if self.collected {
            return WorkerRuntimePoll::OwnerFailure(
                WorkerRuntimeOwnerFailure::ResultAlreadyCollected,
            );
        }
        let completed = match self.try_body_finished() {
            Ok(completed) => completed,
            Err(error) => return WorkerRuntimePoll::OwnerFailure(error),
        };
        if !completed {
            return WorkerRuntimePoll::Running;
        }
        match self.poll_joined(deadline, true) {
            Ok(None) => return WorkerRuntimePoll::Running,
            Err(
                error @ (WorkerRuntimeOwnerFailure::JoinObserverStartFailure { .. }
                | WorkerRuntimeOwnerFailure::JoinObserverHandoffFailure),
            ) => {
                return WorkerRuntimePoll::PendingFailure(error);
            }
            Ok(Some(completion))
                if deadline.is_some_and(|deadline| completion.finished_at > deadline) =>
            {
                return WorkerRuntimePoll::Running
            }
            Ok(Some(WorkerJoinCompletion { result: Ok(()), .. })) => {}
            Ok(Some(WorkerJoinCompletion {
                result: Err(error), ..
            }))
            | Err(error) => {
                self.collected = true;
                return WorkerRuntimePoll::OwnerFailure(error);
            }
        }
        self.collected = true;
        match self.take_result() {
            Ok(result) => WorkerRuntimePoll::Completed(result),
            Err(error) => WorkerRuntimePoll::OwnerFailure(error),
        }
    }

    pub fn join_after_stop(
        mut self,
        notice: impl FnOnce(WorkerRuntimeOwnerFailure),
    ) -> Result<Result<T, E>, WorkerRuntimeOwnerFailure> {
        if self.collected {
            return Err(WorkerRuntimeOwnerFailure::ResultAlreadyCollected);
        }
        self.collected = true;
        let mut state = self
            .join
            .state
            .lock()
            .map_err(|_| WorkerRuntimeOwnerFailure::CompletionLockPoison)?;
        let mut notice = Some(notice);
        loop {
            if let Some(failure) = state.pending_failure.take() {
                drop(state);
                if let Some(notify) = notice.take() {
                    notify(failure);
                }
                state = self
                    .join
                    .state
                    .lock()
                    .map_err(|_| WorkerRuntimeOwnerFailure::CompletionLockPoison)?;
                continue;
            }
            match &state.state {
                WorkerJoinState::Joined(completion) => {
                    let result = completion.result;
                    drop(state);
                    result?;
                    return self.take_result();
                }
                WorkerJoinState::Ready(_) => {
                    let WorkerJoinState::Ready(handle) =
                        std::mem::replace(&mut state.state, WorkerJoinState::Joining)
                    else {
                        return Err(WorkerRuntimeOwnerFailure::ResultAlreadyCollected);
                    };
                    drop(state);
                    native_join(handle)?;
                    return self.take_result();
                }
                WorkerJoinState::Joining | WorkerJoinState::Starting => {
                    state = self
                        .join
                        .changed
                        .wait(state)
                        .map_err(|_| WorkerRuntimeOwnerFailure::CompletionLockPoison)?;
                }
            }
        }
    }

    fn defer_result(
        self,
        observer: impl FnOnce(
                Result<Result<T, E>, WorkerRuntimeOwnerFailure>,
                Option<WorkerRuntimeOwnerFailure>,
            ) + Send
            + 'static,
    ) where
        T: Send + 'static,
        E: Send + 'static,
    {
        self.defer_result_with(observer, || {}, start_join_observer);
    }

    fn defer_result_with(
        mut self,
        observer: impl FnOnce(
                Result<Result<T, E>, WorkerRuntimeOwnerFailure>,
                Option<WorkerRuntimeOwnerFailure>,
            ) + Send
            + 'static,
        before_join_lock: impl FnOnce(),
        start_observer: impl FnOnce(
            &SharedWorkerJoin,
            &mut WorkerJoin,
        ) -> Result<(), WorkerRuntimeOwnerFailure>,
    ) where
        T: Send + 'static,
        E: Send + 'static,
    {
        // callbackはnative join stateを所有するWorkerHandleを捕捉せず、結果boxだけを保持する。
        // Dropで未完workerへ停止を要求する契約も維持する。
        let result = std::sync::Arc::clone(&self.result);
        let owner_failure = std::sync::Arc::clone(&self.owner_failure);
        let callback = move |joined: Result<(), WorkerRuntimeOwnerFailure>, pending| {
            let terminal = joined.and_then(|_| take_worker_result(&result, &owner_failure));
            observer(terminal, pending);
        };
        if self.collected {
            callback(Err(WorkerRuntimeOwnerFailure::ResultAlreadyCollected), None);
            return;
        }
        self.request_stop();
        self.collected = true;
        before_join_lock();
        let mut state = match self.join.state.lock() {
            Ok(state) => state,
            Err(poison) => {
                // PoisonErrorもguardを所有するため、通知前に明示的に解放する。
                drop(poison);
                callback(Err(WorkerRuntimeOwnerFailure::CompletionLockPoison), None);
                return;
            }
        };
        if let WorkerJoinState::Joined(completion) = state.state {
            let pending = state.pending_failure.take();
            drop(state);
            callback(completion.result, pending);
            return;
        }
        // join lock内で本体完了を観測する。本体はcompletion lockを解放してから
        // join lockへ入り、照会側もcompletion lock保持中にjoin lockを取得しない。
        // falseならcallback登録より後に本体の自動起動が必ずjoin lockへ入る。
        if self.is_body_finished() {
            let prior = state.pending_failure;
            if let Err(error) = start_observer(&self.join, &mut state) {
                if state.auto_observer_attempted {
                    state.pending_failure = None;
                    drop(state);
                    callback(Err(error), prior);
                    return;
                }
                // 本体側の自動起動がまだ予定されている間は、最初の失敗と
                // 一回限りの通知先を保持する。自動起動側が次の結果を確定する。
            }
        }
        state.deferred = Some(Box::new(callback));
    }

    pub fn is_body_finished(&self) -> bool {
        // 汚染も正常な実行中と扱わず、回収経路の型付き失敗へ進める。
        self.completion.0.lock().map(|value| *value).unwrap_or(true)
    }

    fn try_body_finished(&self) -> Result<bool, WorkerRuntimeOwnerFailure> {
        match self.completion.0.try_lock() {
            Ok(completed) => Ok(*completed),
            Err(std::sync::TryLockError::WouldBlock) => Ok(false),
            Err(std::sync::TryLockError::Poisoned(_)) => {
                Err(WorkerRuntimeOwnerFailure::CompletionLockPoison)
            }
        }
    }

    pub fn is_thread_finished_by(
        &self,
        deadline: Option<std::time::Instant>,
    ) -> Result<bool, WorkerRuntimeOwnerFailure> {
        // 汚染は従来どおり物理回収経路で実終端の型付き失敗として受理する。
        let completed = self.try_body_finished().unwrap_or(true);
        if !completed {
            return Ok(false);
        }
        self.poll_joined(deadline, true).map(|result| {
            result.is_some_and(|completion| {
                deadline.map_or(true, |deadline| completion.finished_at <= deadline)
            })
        })
    }

    pub fn request_stop(&self) {
        if !self
            .context
            .stop
            .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            self.context.wake.notify();
        }
    }

    pub fn wake(&self) {
        self.context.wake.notify();
    }

    pub fn wait_until_finished(
        &self,
        deadline: Option<std::time::Instant>,
    ) -> Result<bool, WorkerRuntimeOwnerFailure> {
        if let Some(deadline) = deadline {
            // Condvarのwait_timeoutは状態ロックの再取得まで有界とは限らない。
            // 通知受信権を状態照会前に取得し、未取得でも実結果照会を継続する。
            let mut notification = None;
            loop {
                if notification.is_none() {
                    notification = self.join.try_notification_receiver()?;
                }
                let completed = self.try_body_finished()?;
                if self
                    .poll_joined(Some(deadline), completed)?
                    .is_some_and(|completion| completion.finished_at <= deadline)
                {
                    return Ok(true);
                }
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                if remaining.is_zero() {
                    return Ok(false);
                }
                let poll = std::time::Duration::from_millis(WORKER_REAPER_WAIT_POLL_MS);
                if let Some(receiver) = &notification {
                    // 通知は先行しても保持され、送信側は受信権の解放を待たない。
                    match receiver.recv_timeout(remaining.min(poll)) {
                        Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        // 同じownerの両端を使うため通常は到達しない。
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                            return Err(WorkerRuntimeOwnerFailure::MissingReport);
                        }
                    }
                } else if remaining <= poll {
                    // 未取得のまま最終区間を寝切ると期限内joinを見逃す。
                    std::thread::yield_now();
                } else {
                    std::thread::sleep(poll);
                }
            }
        }
        {
            let (completed, wake) = &*self.completion;
            let mut completed = completed
                .lock()
                .map_err(|_| WorkerRuntimeOwnerFailure::CompletionLockPoison)?;
            while !*completed {
                completed = wake
                    .wait(completed)
                    .map_err(|_| WorkerRuntimeOwnerFailure::CompletionLockPoison)?;
            }
        }
        let mut state = self
            .join
            .state
            .lock()
            .map_err(|_| WorkerRuntimeOwnerFailure::CompletionLockPoison)?;
        if let Some(error) = state.pending_failure.take() {
            return Err(error);
        }
        if let Err(error) = start_join_observer(&self.join, &mut state) {
            state.pending_failure = None;
            return Err(error);
        }
        loop {
            if matches!(state.state, WorkerJoinState::Joined(_)) {
                return Ok(true);
            }
            state = self
                .join
                .changed
                .wait(state)
                .map_err(|_| WorkerRuntimeOwnerFailure::CompletionLockPoison)?;
        }
    }

    fn take_result(&mut self) -> Result<Result<T, E>, WorkerRuntimeOwnerFailure> {
        take_worker_result(&self.result, &self.owner_failure)
    }
}

fn take_worker_result<T, E>(
    result: &std::sync::Mutex<Option<Result<T, E>>>,
    owner_failure: &std::sync::Mutex<Option<WorkerRuntimeOwnerFailure>>,
) -> Result<Result<T, E>, WorkerRuntimeOwnerFailure> {
    if let Some(failure) = owner_failure
        .lock()
        .map_err(|_| WorkerRuntimeOwnerFailure::ResultLockPoison)?
        .take()
    {
        return Err(failure);
    }
    result
        .lock()
        .map_err(|_| WorkerRuntimeOwnerFailure::ResultLockPoison)?
        .take()
        .ok_or(WorkerRuntimeOwnerFailure::MissingReport)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WorkerTerminalResult<T> {
    Normal(T),
    StopRequested,
    RuntimeFailure(maleicacid_tuner_hal2_common::HalError),
    PanicOrJoinFailure,
}

impl<T, E> Drop for WorkerHandle<T, E> {
    fn drop(&mut self) {
        if !self.completion.0.lock().is_ok_and(|completed| *completed) {
            self.request_stop();
        }
    }
}

/// 起床要求はatomic値、待機対象は当該workerのthreadに限定する。
#[derive(Clone, Debug)]
struct WorkerWake {
    state: std::sync::Arc<std::sync::atomic::AtomicU8>,
    thread: std::sync::Arc<std::sync::OnceLock<std::thread::Thread>>,
}

impl WorkerWake {
    const PENDING: u8 = 1;
    const CLOSED: u8 = 2;

    fn bind_current_thread(&self) {
        self.thread.get_or_init(std::thread::current);
    }

    fn notify(&self) -> bool {
        if self
            .state
            .fetch_update(
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
                |state| (state & Self::CLOSED == 0).then_some(state | Self::PENDING),
            )
            .is_err()
        {
            return false;
        }
        if let Some(thread) = self.thread.get() {
            thread.unpark();
        }
        true
    }

    fn close(&self) {
        self.state
            .fetch_or(Self::CLOSED, std::sync::atomic::Ordering::AcqRel);
    }

    fn wait_until(&self, deadline: Option<std::time::Instant>) {
        while self
            .state
            .fetch_and(!Self::PENDING, std::sync::atomic::Ordering::AcqRel)
            & (Self::PENDING | Self::CLOSED)
            == 0
        {
            match deadline {
                Some(deadline) => {
                    let Some(remaining) =
                        deadline.checked_duration_since(std::time::Instant::now())
                    else {
                        return;
                    };
                    std::thread::park_timeout(remaining);
                }
                None => std::thread::park(),
            }
        }
    }
}

/// workerだけへ渡す停止観測・待機権限。停止状態は正規ownerだけが変更する。
#[derive(Clone, Debug)]
pub struct WorkerContext {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    wake: WorkerWake,
}

impl WorkerContext {
    fn new() -> Self {
        Self {
            stop: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            wake: WorkerWake {
                state: std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0)),
                thread: std::sync::Arc::new(std::sync::OnceLock::new()),
            },
        }
    }

    pub fn stop_requested(&self) -> bool {
        self.stop.load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn wait_until(&self, deadline: Option<std::time::Instant>) {
        if self.stop_requested() {
            return;
        }
        self.wake.wait_until(deadline)
    }

    pub fn wake(&self) {
        self.wake.notify();
    }
}

/// 既存workerの起床権限だけを共有する。join/stopの所有権は移動しない。
#[derive(Clone, Debug)]
pub struct WorkerRuntimeWakeHandle {
    wake: WorkerWake,
}

impl WorkerRuntimeWakeHandle {
    pub fn wake(&self) -> Result<(), maleicacid_tuner_hal2_common::HalError> {
        if self.wake.notify() {
            Ok(())
        } else {
            Err(maleicacid_tuner_hal2_common::HalError::cleanup_failed(
                "ワーカー起床",
                "終了済みワーカーへ起床を要求できません",
            ))
        }
    }
}

/// device層とservice層が共有するgeneric worker lifecycleの正規owner。
/// 全thread生成と従属reaper/supervisor handleはここから発行する。
pub struct WorkerRuntime<T = ()> {
    owner_id: i64,
    generation: u64,
    handle: Option<WorkerHandle<WorkerTerminalResult<T>, ()>>,
}

impl<T> WorkerRuntime<T> {
    pub fn wake_handle(
        &self,
    ) -> Result<WorkerRuntimeWakeHandle, maleicacid_tuner_hal2_common::HalError> {
        let handle =
            self.handle
                .as_ref()
                .ok_or(maleicacid_tuner_hal2_common::HalError::NotInitialized {
                    resource: "ワーカーハンドル",
                })?;
        Ok(WorkerRuntimeWakeHandle {
            wake: handle.context.wake.clone(),
        })
    }

    pub fn wake(&self) -> Result<(), maleicacid_tuner_hal2_common::HalError> {
        self.wake_handle()?.wake()
    }
    pub const fn owner_id(&self) -> i64 {
        self.owner_id
    }
    pub const fn generation(&self) -> u64 {
        self.generation
    }
    pub fn is_body_finished(&self) -> bool {
        self.handle
            .as_ref()
            .map(|handle| handle.is_body_finished())
            .unwrap_or(true)
    }

    pub fn observe_body_completion(&self) -> WorkerBodyCompletionObservation {
        match self.handle.as_ref() {
            None => WorkerBodyCompletionObservation::Finished,
            Some(handle) => match handle.completion.0.try_lock() {
                Ok(completed) if *completed => WorkerBodyCompletionObservation::Finished,
                Ok(_) => WorkerBodyCompletionObservation::Running,
                Err(std::sync::TryLockError::WouldBlock) => {
                    WorkerBodyCompletionObservation::Contended(WorkerBodyCompletionWait {
                        completion: std::sync::Arc::clone(&handle.completion),
                    })
                }
                Err(std::sync::TryLockError::Poisoned(_)) => {
                    WorkerBodyCompletionObservation::Poisoned
                }
            },
        }
    }

    pub fn is_finished(&self) -> Result<bool, WorkerRuntimeOwnerFailure> {
        self.is_finished_by(None)
    }

    pub fn is_finished_by(
        &self,
        deadline: Option<std::time::Instant>,
    ) -> Result<bool, WorkerRuntimeOwnerFailure> {
        self.handle
            .as_ref()
            .map(|handle| handle.is_thread_finished_by(deadline))
            .unwrap_or(Ok(true))
    }
    pub fn request_stop(&self) {
        if let Some(handle) = self.handle.as_ref() {
            handle.request_stop();
        }
    }

    pub fn join(self, notice: impl FnOnce(WorkerRuntimeOwnerFailure)) -> WorkerTerminalResult<T> {
        match self.join_with_result(notice) {
            Ok(terminal) => terminal,
            Err(failure) => failure.into_terminal_result("WorkerRuntime"),
        }
    }

    pub fn join_with_result(
        mut self,
        notice: impl FnOnce(WorkerRuntimeOwnerFailure),
    ) -> Result<WorkerTerminalResult<T>, WorkerRuntimeOwnerFailure> {
        let Some(handle) = self.handle.take() else {
            return Err(WorkerRuntimeOwnerFailure::ResultAlreadyCollected);
        };
        match handle.join_after_stop(notice) {
            Ok(Ok(result)) => Ok(result),
            Err(failure) => Err(failure),
            Ok(Err(())) => Err(WorkerRuntimeOwnerFailure::MissingReport),
        }
    }

    pub fn defer_terminal_result(
        mut self,
        observer: impl FnOnce(
                Result<WorkerTerminalResult<T>, WorkerRuntimeOwnerFailure>,
                Option<WorkerRuntimeOwnerFailure>,
            ) + Send
            + 'static,
    ) where
        T: Send + 'static,
    {
        let Some(handle) = self.handle.take() else {
            observer(Err(WorkerRuntimeOwnerFailure::ResultAlreadyCollected), None);
            return;
        };
        handle.defer_result(move |result, pending| {
            let terminal = result
                .and_then(|result| result.map_err(|()| WorkerRuntimeOwnerFailure::MissingReport));
            observer(terminal, pending);
        });
    }
}

struct WorkerRuntimeReaperGroup<K> {
    keys: Vec<K>,
    submission_update_pending: bool,
}

struct WorkerRuntimeReaperPendingState<K, V> {
    entries: std::collections::BTreeMap<K, V>,
    groups: std::collections::BTreeMap<u64, WorkerRuntimeReaperGroup<K>>,
    release_observers: Vec<WorkerReaperReleaseObserver<K>>,
    next_group_id: u64,
    capacity: usize,
}

// 解放の観測は呼出し中だけ登録する。予約・実行権限を保持せず、履歴は作らない。
struct WorkerReaperReleaseObserver<K> {
    keys: Vec<K>,
    active: std::sync::Weak<()>,
    released_at: Option<std::time::Instant>,
}

pub struct WorkerRuntimeReaperPending<K, V> {
    // runnerに渡したviewは投入済みgroupにだけ変更権限を持つ。
    group_id: Option<u64>,
    state: std::sync::Arc<PoisonTrackedMutex<WorkerRuntimeReaperPendingState<K, V>>>,
    failure: std::sync::Arc<WorkerReaperFailureState>,
}

#[derive(Default)]
struct WorkerReaperFailureState {
    receiver_unavailable: std::sync::atomic::AtomicBool,
    terminal_failure: std::sync::Mutex<Option<maleicacid_tuner_hal2_common::HalError>>,
}

impl WorkerReaperFailureState {
    fn check_receiver(
        &self,
        try_only: bool,
    ) -> Result<bool, maleicacid_tuner_hal2_common::HalError> {
        use maleicacid_tuner_hal2_common::{HalError, WorkerLockKind};
        if self
            .receiver_unavailable
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(HalError::WorkerReaperUnavailable);
        }
        let poison = || HalError::WorkerLockPoisoned {
            owner: "ワーカー回収終端",
            lock: WorkerLockKind::Result,
        };
        let failure = if try_only {
            match self.terminal_failure.try_lock() {
                Ok(failure) => failure,
                Err(std::sync::TryLockError::WouldBlock) => return Ok(false),
                Err(std::sync::TryLockError::Poisoned(_)) => return Err(poison()),
            }
        } else {
            self.terminal_failure.lock().map_err(|_| poison())?
        };
        match failure.as_ref() {
            Some(error) => Err(error.clone()),
            None => Ok(true),
        }
    }

    fn record_terminal(&self, terminal: &WorkerTerminalResult<()>) {
        let error = match terminal {
            WorkerTerminalResult::RuntimeFailure(error) => error.clone(),
            WorkerTerminalResult::PanicOrJoinFailure => {
                maleicacid_tuner_hal2_common::HalError::WorkerReaperPanicked
            }
            WorkerTerminalResult::Normal(()) | WorkerTerminalResult::StopRequested => return,
        };
        self.record_failure(error);
    }

    fn record_failure(&self, error: maleicacid_tuner_hal2_common::HalError) {
        match self.terminal_failure.lock() {
            Ok(mut failure) => {
                if failure.is_none() {
                    *failure = Some(error);
                }
            }
            Err(_) => self.mark_receiver_unavailable(),
        }
    }

    fn mark_receiver_unavailable(&self) {
        self.receiver_unavailable
            .store(true, std::sync::atomic::Ordering::Release);
    }
}

fn lock_reaper_receiver<'a, J>(
    receiver: &'a PoisonTrackedMutex<std::sync::mpsc::Receiver<J>>,
    failure: &WorkerReaperFailureState,
) -> Result<
    std::sync::MutexGuard<'a, std::sync::mpsc::Receiver<J>>,
    maleicacid_tuner_hal2_common::HalError,
> {
    receiver.lock().map_err(|poison| {
        failure.mark_receiver_unavailable();
        maleicacid_tuner_hal2_common::HalError::LockPoisoned(poison)
    })
}

impl<K, V> Clone for WorkerRuntimeReaperPending<K, V> {
    fn clone(&self) -> Self {
        Self {
            group_id: self.group_id,
            state: std::sync::Arc::clone(&self.state),
            failure: std::sync::Arc::clone(&self.failure),
        }
    }
}

impl<K, V> WorkerRuntimeReaperPending<K, V> {
    fn new(capacity: usize) -> Self {
        Self {
            group_id: None,
            state: std::sync::Arc::new(PoisonTrackedMutex::new(
                WorkerRuntimeReaperPendingState {
                    entries: std::collections::BTreeMap::new(),
                    groups: std::collections::BTreeMap::new(),
                    release_observers: Vec::new(),
                    next_group_id: 1,
                    capacity,
                },
                RuntimeLockKind::WorkerReaperPending,
            )),
            failure: std::sync::Arc::new(WorkerReaperFailureState::default()),
        }
    }

    fn for_group(&self, group_id: u64) -> Self {
        Self {
            group_id: Some(group_id),
            ..self.clone()
        }
    }

    fn lock_state(
        &self,
    ) -> Result<
        std::sync::MutexGuard<'_, WorkerRuntimeReaperPendingState<K, V>>,
        maleicacid_tuner_hal2_common::HalError,
    > {
        self.failure.check_receiver(false)?;
        self.state
            .lock()
            .map_err(maleicacid_tuner_hal2_common::HalError::LockPoisoned)
    }

    fn try_lock_state(
        &self,
    ) -> Result<
        Option<std::sync::MutexGuard<'_, WorkerRuntimeReaperPendingState<K, V>>>,
        maleicacid_tuner_hal2_common::HalError,
    > {
        if !self.failure.check_receiver(true)? {
            return Ok(None);
        }
        self.state
            .try_lock()
            .map_err(maleicacid_tuner_hal2_common::HalError::LockPoisoned)
    }
}

impl<K, V> WorkerRuntimeReaperPending<K, V>
where
    K: Ord + Clone,
    V: Clone,
{
    fn reserve_group(
        &self,
        reservations: impl IntoIterator<Item = (K, V)>,
    ) -> Result<u64, maleicacid_tuner_hal2_common::HalError> {
        let reservations: Vec<_> = reservations.into_iter().collect();
        if reservations.is_empty() {
            return Err(maleicacid_tuner_hal2_common::HalError::internal(
                maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                "ワーカー回収予約グループには1つ以上のキーが必要です",
            ));
        }
        let mut state = self.lock_state()?;
        if state.groups.len() >= state.capacity {
            return Err(maleicacid_tuner_hal2_common::HalError::Busy {
                path: None,
                detail: maleicacid_tuner_hal2_common::HalErrorDetail::new(
                    "ワーカー回収予約の容量が不足しています",
                ),
            });
        }
        let mut seen = std::collections::BTreeSet::new();
        if reservations
            .iter()
            .any(|(key, _)| state.entries.contains_key(key) || !seen.insert(key))
        {
            return Err(maleicacid_tuner_hal2_common::HalError::internal(
                maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                "ワーカー回収で重複したendpoint leaseを受け取りました",
            ));
        }
        let group_id = state.next_group_id;
        state.next_group_id = state.next_group_id.checked_add(1).ok_or_else(|| {
            maleicacid_tuner_hal2_common::HalError::internal(
                maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                "ワーカー回収予約グループIDを発行できません",
            )
        })?;
        let mut keys = Vec::with_capacity(reservations.len());
        for (key, value) in reservations {
            state.entries.insert(key.clone(), value);
            keys.push(key);
        }
        state.groups.insert(
            group_id,
            WorkerRuntimeReaperGroup {
                keys,
                submission_update_pending: false,
            },
        );
        Ok(group_id)
    }

    // 再投入では既存予約を維持しつつ、以前の投入用変更票を失効させる。
    fn renew_group_id(&self, group_id: u64) -> Result<u64, maleicacid_tuner_hal2_common::HalError> {
        let mut state = self.lock_state()?;
        let next = state.next_group_id;
        let following = next.checked_add(1).ok_or_else(|| {
            maleicacid_tuner_hal2_common::HalError::internal(
                maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                "ワーカー回収予約グループIDを発行できません",
            )
        })?;
        let mut group = state.groups.remove(&group_id).ok_or_else(|| {
            maleicacid_tuner_hal2_common::HalError::internal(
                maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                "ワーカー回収予約グループが見つかりません",
            )
        })?;
        state.next_group_id = following;
        group.submission_update_pending = true;
        state.groups.insert(next, group);
        Ok(next)
    }

    fn update_group_value_locked(
        state: &mut WorkerRuntimeReaperPendingState<K, V>,
        group_id: u64,
        value: V,
        from_submission: bool,
    ) -> Result<(), maleicacid_tuner_hal2_common::HalError> {
        let group = state.groups.get_mut(&group_id).ok_or_else(|| {
            maleicacid_tuner_hal2_common::HalError::internal(
                maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                "ワーカー回収予約グループが見つかりません",
            )
        })?;
        if from_submission && !group.submission_update_pending {
            return Err(maleicacid_tuner_hal2_common::HalError::internal(
                maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                "ワーカー回収の投入用変更票は失効しています",
            ));
        }
        if group
            .keys
            .iter()
            .any(|key| !state.entries.contains_key(key))
        {
            return Err(maleicacid_tuner_hal2_common::HalError::internal(
                maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                "ワーカー回収予約キーが見つかりません",
            ));
        }
        for key in &group.keys {
            state.entries.insert(key.clone(), value.clone());
        }
        group.submission_update_pending = false;
        Ok(())
    }

    fn release_group(&self, group_id: u64) -> Result<(), maleicacid_tuner_hal2_common::HalError> {
        let mut state = self.lock_state()?;
        let group = state.groups.remove(&group_id).ok_or_else(|| {
            maleicacid_tuner_hal2_common::HalError::internal(
                maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                "ワーカー回収予約グループは保留中ではありません",
            )
        })?;
        for key in &group.keys {
            state.entries.remove(key);
        }
        // 解放を確定した時刻を、現在待っている照会だけに伝える。
        let released_at = std::time::Instant::now();
        state.release_observers.retain_mut(|observer| {
            if observer.active.strong_count() == 0 {
                return false;
            }
            if observer.keys.iter().any(|key| group.keys.contains(key)) {
                observer.released_at = Some(released_at);
            }
            true
        });
        Ok(())
    }

    fn same_owner(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.state, &other.state)
    }

    pub fn pending_value(
        &self,
        key: &K,
    ) -> Result<Option<V>, maleicacid_tuner_hal2_common::HalError> {
        self.lock_state()
            .map(|state| state.entries.get(key).cloned())
    }

    pub fn any_pending<const N: usize>(
        &self,
        keys: [&K; N],
    ) -> Result<bool, maleicacid_tuner_hal2_common::HalError> {
        let state = self.lock_state()?;
        Ok(keys.into_iter().any(|key| state.entries.contains_key(key)))
    }

    pub fn try_any_pending<const N: usize>(
        &self,
        keys: [&K; N],
    ) -> Result<Option<bool>, maleicacid_tuner_hal2_common::HalError> {
        Ok(self
            .try_lock_state()?
            .map(|state| keys.into_iter().any(|key| state.entries.contains_key(key))))
    }

    pub fn begin_release_wait<const N: usize>(
        &self,
        keys: [&K; N],
    ) -> Result<WorkerReaperReleaseWait<K, V, N>, maleicacid_tuner_hal2_common::HalError> {
        let mut wait = WorkerReaperReleaseWait {
            pending: Self {
                group_id: None,
                ..self.clone()
            },
            keys: keys.map(Clone::clone),
            active: std::sync::Arc::new(()),
            registered: false,
            initial: WorkerReaperRelease::Contended,
        };
        wait.initial = wait.observe()?;
        Ok(wait)
    }

    pub fn wait_until_released<const N: usize>(
        &self,
        keys: [&K; N],
        deadline: std::time::Instant,
    ) -> Result<(), maleicacid_tuner_hal2_common::HalError> {
        self.begin_release_wait(keys)?.wait(deadline)
    }

    fn owned_group_mut<'a>(
        &self,
        groups: &'a mut std::collections::BTreeMap<u64, WorkerRuntimeReaperGroup<K>>,
        key: &K,
    ) -> Result<&'a mut WorkerRuntimeReaperGroup<K>, maleicacid_tuner_hal2_common::HalError> {
        self.group_id
            .and_then(|id| groups.get_mut(&id))
            .filter(|group| group.keys.contains(key))
            .ok_or_else(|| {
                maleicacid_tuner_hal2_common::HalError::internal(
                    maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                    "ワーカー回収の変更権限と予約キーが一致しません",
                )
            })
    }

    /// 同じ回収グループに親子objectのキーを追加し、容量を再予約しない。
    /// 既に別グループが保持しているキーは実行権限を重複させない。
    pub fn attach_to_group(
        &self,
        anchor: &K,
        key: K,
        value: V,
    ) -> Result<bool, maleicacid_tuner_hal2_common::HalError> {
        let mut state = self.lock_state()?;
        let state = &mut *state;
        let group = self.owned_group_mut(&mut state.groups, anchor)?;
        if state.entries.contains_key(&key) {
            return Ok(false);
        }
        group.keys.push(key.clone());
        group.submission_update_pending = false;
        state.entries.insert(key, value);
        Ok(true)
    }

    pub fn update_value(
        &self,
        key: &K,
        value: V,
    ) -> Result<(), maleicacid_tuner_hal2_common::HalError> {
        let mut state = self.lock_state()?;
        let state = &mut *state;
        let group = self.owned_group_mut(&mut state.groups, key)?;
        let slot = state.entries.get_mut(key).ok_or_else(|| {
            maleicacid_tuner_hal2_common::HalError::internal(
                maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                "ワーカー回収の保留キーは予約されていません",
            )
        })?;
        *slot = value;
        group.submission_update_pending = false;
        Ok(())
    }

    #[cfg(test)]
    fn pending_group_count(&self) -> Result<usize, maleicacid_tuner_hal2_common::HalError> {
        self.lock_state().map(|state| state.groups.len())
    }
}

#[cfg(feature = "test-reaper-state-lock")]
std::thread_local! {
    static REGISTERED_REAPER_WAIT_CONTENDED_FOR_TEST: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
    static REAPER_WAIT_CONTENDED_FOR_TEST: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(feature = "test-reaper-state-lock")]
pub fn on_registered_reaper_wait_contended_for_test(action: impl FnOnce() + 'static) {
    REGISTERED_REAPER_WAIT_CONTENDED_FOR_TEST.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(action));
    });
}

// 実際に競合を観測してからロックを解放する試験用の一回限りの同期入口。
#[cfg(feature = "test-reaper-state-lock")]
pub fn on_reaper_wait_contended_for_test(action: impl FnOnce() + 'static) {
    REAPER_WAIT_CONTENDED_FOR_TEST.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(action));
    });
}

/// 最初に保留を確認した呼出しの解放観測票。予約変更権限は持たない。
#[must_use]
pub struct WorkerReaperReleaseWait<K, V, const N: usize> {
    pending: WorkerRuntimeReaperPending<K, V>,
    keys: [K; N],
    active: std::sync::Arc<()>,
    registered: bool,
    initial: WorkerReaperRelease,
}

impl<K: Ord + Clone, V: Clone, const N: usize> WorkerReaperReleaseWait<K, V, N> {
    fn observe(&mut self) -> Result<WorkerReaperRelease, maleicacid_tuner_hal2_common::HalError> {
        let Some(mut state) = self.pending.try_lock_state()? else {
            #[cfg(feature = "test-reaper-state-lock")]
            if self.registered {
                if let Some(action) =
                    REGISTERED_REAPER_WAIT_CONTENDED_FOR_TEST.with(|slot| slot.borrow_mut().take())
                {
                    action();
                }
            }
            return Ok(WorkerReaperRelease::Contended);
        };
        let identity = std::sync::Arc::downgrade(&self.active);
        let pending = self.keys.iter().any(|key| state.entries.contains_key(key));
        // 保留の確認と証跡登録は同じ予約台帳ロック内で行う。
        // 未完の間だけ登録し、初回解放済みには履歴を生成しない。
        if !self.registered {
            if !pending {
                return Ok(WorkerReaperRelease::Released(None));
            }
            state
                .release_observers
                .retain(|observer| observer.active.strong_count() != 0);
            state.release_observers.push(WorkerReaperReleaseObserver {
                keys: self.keys.to_vec(),
                active: identity,
                released_at: None,
            });
            self.registered = true;
            return Ok(WorkerReaperRelease::Pending);
        }
        let index = state
            .release_observers
            .iter()
            .position(|observer| observer.active.ptr_eq(&identity))
            .ok_or_else(|| {
                maleicacid_tuner_hal2_common::HalError::internal(
                    maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                    "回収解放の照会が登録されていません",
                )
            })?;
        if pending {
            state.release_observers[index].released_at = None;
            Ok(WorkerReaperRelease::Pending)
        } else {
            Ok(WorkerReaperRelease::Released(
                state.release_observers.swap_remove(index).released_at,
            ))
        }
    }

    pub fn is_released(&self) -> bool {
        matches!(self.initial, WorkerReaperRelease::Released(_))
    }

    pub fn wait(
        mut self,
        deadline: std::time::Instant,
    ) -> Result<(), maleicacid_tuner_hal2_common::HalError> {
        if self.is_released()
            || WorkerRuntime::wait_for_reaper_release(deadline, || {
                let release = self.observe()?;
                // 初回競合のため確定時刻を取得できなかった場合、期限後の空きは成功証跡ではない。
                if release == WorkerReaperRelease::Released(None)
                    && std::time::Instant::now() >= deadline
                {
                    return Ok(WorkerReaperRelease::Contended);
                }
                Ok(release)
            })?
        {
            Ok(())
        } else {
            Err(maleicacid_tuner_hal2_common::HalError::cleanup_failed(
                "ワーカー回収の受付待機",
                "既存の回収期限内に保留所有権が解放されませんでした",
            ))
        }
    }
}

type WorkerReaperRunner<K, V, J> =
    dyn Fn(J, WorkerRuntimeReaperPending<K, V>, WorkerContext) + Send + Sync + 'static;
type WorkerReaperReservationRunner<K, V, J> = dyn Fn(
        J,
        WorkerContext,
        WorkerRuntimeReaperReservation<K, V>,
    ) -> Result<
        Option<(J, WorkerRuntimeReaperReservation<K, V>)>,
        maleicacid_tuner_hal2_common::HalError,
    > + Send
    + Sync
    + 'static;

// 旧cleanup runnerへのpending引渡しを内部adapterだけに閉じる。
type WorkerReaperOwnedRunner<K, V, J> = dyn Fn(
        J,
        WorkerRuntimeReaperPending<K, V>,
        WorkerContext,
        WorkerRuntimeReaperReservation<K, V>,
    ) -> Result<
        Option<(J, WorkerRuntimeReaperReservation<K, V>)>,
        maleicacid_tuner_hal2_common::HalError,
    > + Send
    + Sync
    + 'static;

/// 回収の正本が持つ確定時刻。未登録の初回照会など時刻証跡がない場合は観測時刻を使う。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorkerReaperRelease {
    // 未完を確認できた場合と、状態ロックを取得できない場合を区別する。
    Contended,
    Pending,
    Released(Option<std::time::Instant>),
}

impl WorkerRuntime<()> {
    /// 既存の回収所有者が完了するまで、状態ロックを保持せずに待機する。
    /// falseは期限超過であり、確認関数の失敗とは区別する。
    pub fn wait_for_reaper_release(
        deadline: std::time::Instant,
        mut observe: impl FnMut() -> Result<WorkerReaperRelease, maleicacid_tuner_hal2_common::HalError>,
    ) -> Result<bool, maleicacid_tuner_hal2_common::HalError> {
        let started = std::time::Instant::now();
        let mut pending_observed = false;
        loop {
            match observe()? {
                WorkerReaperRelease::Released(at) => {
                    // ゼロ予算の初回照会は既に完了しているかだけを検査する。
                    if deadline <= started && !pending_observed && at.is_none() {
                        return Ok(true);
                    }
                    // 既に未完を確認した場合、待機開始前の旧回収時刻を使わない。
                    let released = at
                        .filter(|at| !pending_observed || *at >= started)
                        .unwrap_or_else(std::time::Instant::now);
                    return Ok(released <= deadline);
                }
                WorkerReaperRelease::Pending => pending_observed = true,
                WorkerReaperRelease::Contended => {
                    #[cfg(feature = "test-reaper-state-lock")]
                    if let Some(action) =
                        REAPER_WAIT_CONTENDED_FOR_TEST.with(|slot| slot.borrow_mut().take())
                    {
                        action();
                    }
                }
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return Ok(false);
            }
            let poll = std::time::Duration::from_millis(WORKER_REAPER_WAIT_POLL_MS);
            if remaining <= poll {
                // 最終区間だけは実行権を譲りながら再照会し、時刻証跡のない
                // ロック取得も期限内に観測する。通常の待機周期を増やさない。
                std::thread::yield_now();
            } else {
                std::thread::sleep(poll);
            }
        }
    }

    pub fn retain_cleanup<T>(value: T) -> WorkerRuntimeCleanup<T> {
        WorkerRuntimeCleanup {
            state: std::sync::Arc::new(std::sync::Mutex::new(WorkerCleanupState {
                attempt: 0,
                phase: WorkerCleanupPhase::Ready(value),
            })),
        }
    }

    pub fn spawn<T, F, C>(
        thread_name: String,
        owner_id: i64,
        generation: u64,
        worker: F,
        completion_signal: C,
    ) -> std::io::Result<WorkerRuntime<T>>
    where
        T: Send + 'static,
        F: FnOnce(WorkerContext) -> Result<T, maleicacid_tuner_hal2_common::HalError>
            + Send
            + 'static,
        C: FnOnce() + Send + 'static,
    {
        Self::spawn_with_context(
            thread_name,
            owner_id,
            generation,
            WorkerContext::new(),
            worker,
            |_| {},
            completion_signal,
        )
    }

    pub fn spawn_observed<T, F, C>(
        thread_name: String,
        owner_id: i64,
        generation: u64,
        worker: F,
        terminal_observer: C,
    ) -> std::io::Result<WorkerRuntime<T>>
    where
        T: Send + 'static,
        F: FnOnce(WorkerContext) -> Result<T, maleicacid_tuner_hal2_common::HalError>
            + Send
            + 'static,
        C: FnOnce(&WorkerTerminalResult<T>) + Send + 'static,
    {
        Self::spawn_with_context(
            thread_name,
            owner_id,
            generation,
            WorkerContext::new(),
            worker,
            terminal_observer,
            || {},
        )
    }

    fn spawn_with_context<T, F, C>(
        thread_name: String,
        owner_id: i64,
        generation: u64,
        context: WorkerContext,
        worker: F,
        terminal_observer: C,
        body_completion_signal: impl FnOnce() + Send + 'static,
    ) -> std::io::Result<WorkerRuntime<T>>
    where
        T: Send + 'static,
        F: FnOnce(WorkerContext) -> Result<T, maleicacid_tuner_hal2_common::HalError>
            + Send
            + 'static,
        C: FnOnce(&WorkerTerminalResult<T>) + Send + 'static,
    {
        let handle = WorkerHandle::start_with_context(
            thread_name,
            move |context| {
                let terminal = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    worker(context.clone())
                })) {
                    Ok(Ok(_result)) if context.stop_requested() => {
                        WorkerTerminalResult::StopRequested
                    }
                    Ok(Ok(result)) => WorkerTerminalResult::Normal(result),
                    Ok(Err(error)) => WorkerTerminalResult::RuntimeFailure(error),
                    Err(_) => WorkerTerminalResult::PanicOrJoinFailure,
                };
                context.wake.close();
                terminal_observer(&terminal);
                Ok::<_, ()>(terminal)
            },
            context,
            body_completion_signal,
        )?;
        Ok(WorkerRuntime {
            owner_id,
            generation,
            handle: Some(handle),
        })
    }

    pub fn spawn_controlled_handle<T, E>(
        name: String,
        run: impl FnOnce(WorkerContext) -> Result<T, E> + Send + 'static,
    ) -> std::io::Result<WorkerHandle<T, E>>
    where
        T: Send + 'static,
        E: Send + 'static,
    {
        WorkerHandle::start(name, run)
    }

    pub fn spawn_handle<T, E>(
        name: String,
        run: impl FnOnce() -> Result<T, E> + Send + 'static,
    ) -> std::io::Result<WorkerHandle<T, E>>
    where
        T: Send + 'static,
        E: Send + 'static,
    {
        Self::spawn_controlled_handle(name, move |_| run())
    }

    pub fn start_reaper_queue<K, V, J>(
        capacity: usize,
        thread_prefix: &'static str,
        runner: std::sync::Arc<WorkerReaperRunner<K, V, J>>,
    ) -> Result<WorkerRuntimeReaperQueue<K, V, J>, maleicacid_tuner_hal2_common::HalError>
    where
        K: Ord + Clone + Send + 'static,
        V: Clone + Send + 'static,
        J: Send + 'static,
    {
        // 独立した1件の回収が遅延しても、別の回収を1件進められる最小構成。
        WorkerRuntimeReaperQueue::start(capacity, capacity.clamp(1, 2), thread_prefix, runner)
    }

    /// 既存lane上で物理回収し、必要なとき同じ予約を呼出元へ返す。
    /// 予約所有者へキュー全体の変更権限を渡さない。
    /// ```compile_fail
    /// use maleicacid_tuner_hal2_control_core::{WorkerRuntime, WorkerRuntimeReaperPending};
    /// use std::sync::Arc;
    /// let _ = WorkerRuntime::start_reaper_queue_with_reservation(
    ///     1, "reservation", Arc::new(|_: (), _: WorkerRuntimeReaperPending<u32, u32>, _, _| Ok(None)),
    /// );
    /// ```
    pub fn start_reaper_queue_with_reservation<K, V, J>(
        capacity: usize,
        thread_prefix: &'static str,
        runner: std::sync::Arc<WorkerReaperReservationRunner<K, V, J>>,
    ) -> Result<WorkerRuntimeReaperQueue<K, V, J>, maleicacid_tuner_hal2_common::HalError>
    where
        K: Ord + Clone + Send + 'static,
        V: Clone + Send + 'static,
        J: Send + 'static,
    {
        WorkerRuntimeReaperQueue::start_owned(
            capacity,
            capacity.clamp(1, 2),
            thread_prefix,
            std::sync::Arc::new(move |job, _, context, reservation| {
                runner(job, context, reservation)
            }),
        )
    }

    pub fn supervisor<K, A, R>(
        capacity: usize,
        deadline: std::time::Duration,
    ) -> WorkerRuntimeSupervisor<K, A, R> {
        WorkerRuntimeSupervisor::new(capacity, deadline)
    }

    pub fn checked_next_generation(current: u64) -> Option<u64> {
        current.checked_add(1)
    }
}

/// `WorkerRuntime`が発行するopaqueなbounded reaper handle。
///
/// 保留状態の照会から既存予約の変更権限は取得できない。
/// ```compile_fail
/// use maleicacid_tuner_hal2_control_core::WorkerRuntimeReaperQueue;
/// fn change_observed_group(queue: &WorkerRuntimeReaperQueue<u32, u32, ()>) {
///     queue.observe_group(&7).unwrap().unwrap().compare_and_update(99).unwrap();
/// }
/// ```
pub struct WorkerRuntimeReaperQueue<K, V, J> {
    lanes: std::sync::Arc<Vec<WorkerRuntime<()>>>,
    sender: std::sync::Arc<std::sync::mpsc::Sender<WorkerRuntimeReaperQueuedJob<J>>>,
    pending: WorkerRuntimeReaperPending<K, V>,
}

struct WorkerRuntimeReaperQueuedJob<J> {
    job: J,
    group_id: u64,
}

#[must_use = "reaper pending reservation must be released or transferred to the reaper queue"]
pub struct WorkerRuntimeReaperReservation<K: Ord + Clone, V: Clone> {
    pending: WorkerRuntimeReaperPending<K, V>,
    group_id: u64,
    transferred: bool,
    retain_on_panic: bool,
}

/// 予約をlaneへ移した後も、当該groupの分類変更だけを許す一回限りの権限。
pub struct WorkerRuntimeReaperGroupUpdate<K, V> {
    pending: WorkerRuntimeReaperPending<K, V>,
    group_id: u64,
}

impl<K: Ord + Clone, V: Clone> WorkerRuntimeReaperGroupUpdate<K, V> {
    pub fn update(self, value: V) -> Result<(), maleicacid_tuner_hal2_common::HalError> {
        let mut state = self.pending.lock_state()?;
        WorkerRuntimeReaperPending::update_group_value_locked(
            &mut state,
            self.group_id,
            value,
            true,
        )
    }
}

impl<K, V> WorkerRuntimeReaperReservation<K, V>
where
    K: Ord + Clone,
    V: Clone,
{
    /// 同一予約グループの値を変更し、以前の投入用変更票を失効させる。容量と所有者は変えない。
    /// ```compile_fail
    /// use maleicacid_tuner_hal2_control_core::WorkerRuntimeReaperReservation;
    /// fn mint(reservation: &mut WorkerRuntimeReaperReservation<u32, u32>) {
    ///     let _ = reservation.group_update_authority();
    /// }
    /// ```
    pub fn update_group_value(
        &mut self,
        value: V,
    ) -> Result<(), maleicacid_tuner_hal2_common::HalError> {
        let mut state = self.pending.lock_state()?;
        WorkerRuntimeReaperPending::update_group_value_locked(
            &mut state,
            self.group_id,
            value,
            false,
        )
    }

    fn release(mut self) -> Result<(), maleicacid_tuner_hal2_common::HalError> {
        // 明示的な解放失敗は呼出元へ返し、Dropから二重実行しない。
        self.transferred = true;
        self.pending.release_group(self.group_id)
    }

    fn transfer(mut self) {
        // canonical pending group と queued job が以後の所有者になる。
        self.transferred = true;
    }
}

impl<K: Ord + Clone, V: Clone> Drop for WorkerRuntimeReaperReservation<K, V> {
    fn drop(&mut self) {
        // laneの異常終端時は既存回収義務を保留したまま、上位の終端診断へ委ねる。
        if self.transferred || (self.retain_on_panic && std::thread::panicking()) {
            return;
        }
        if let Err(error) = self.pending.release_group(self.group_id) {
            self.pending.failure.record_failure(
                maleicacid_tuner_hal2_common::HalError::composed_failure(
                    "未投入のワーカー回収予約を返却できません",
                    maleicacid_tuner_hal2_common::HalError::WorkerReaperUnavailable,
                    error,
                ),
            );
        }
    }
}

impl<K, V, J> Clone for WorkerRuntimeReaperQueue<K, V, J> {
    fn clone(&self) -> Self {
        Self {
            lanes: std::sync::Arc::clone(&self.lanes),
            sender: self.sender.clone(),
            pending: self.pending.clone(),
        }
    }
}

impl<K, V, J> WorkerRuntimeReaperQueue<K, V, J> {
    /// 共有回収器の失敗と予約正本の汚染を確認し、値やlockを持ち出さない。
    pub fn check_health(&self) -> Result<(), maleicacid_tuner_hal2_common::HalError> {
        drop(self.pending.lock_state()?);
        Ok(())
    }
}

impl<K, V, J> WorkerRuntimeReaperQueue<K, V, J>
where
    K: Ord + Clone + Send + 'static,
    V: Clone + Send + 'static,
    J: Send + 'static,
{
    fn start(
        capacity: usize,
        lane_count: usize,
        thread_prefix: &'static str,
        runner: std::sync::Arc<WorkerReaperRunner<K, V, J>>,
    ) -> Result<Self, maleicacid_tuner_hal2_common::HalError> {
        let runner: std::sync::Arc<WorkerReaperOwnedRunner<K, V, J>> =
            std::sync::Arc::new(move |job, pending, context, reservation| {
                runner(job, pending, context);
                reservation.release()?;
                Ok(None)
            });
        Self::start_owned(capacity, lane_count, thread_prefix, runner)
    }

    fn start_owned(
        capacity: usize,
        lane_count: usize,
        thread_prefix: &'static str,
        runner: std::sync::Arc<WorkerReaperOwnedRunner<K, V, J>>,
    ) -> Result<Self, maleicacid_tuner_hal2_common::HalError> {
        // 受付数は予約groupが一元管理する。継続時は同じgroupを保持する。
        let (sender, receiver) = std::sync::mpsc::channel();
        let sender = std::sync::Arc::new(sender);
        let weak_sender = std::sync::Arc::downgrade(&sender);
        let pending = WorkerRuntimeReaperPending::new(capacity.max(1));
        let receiver = std::sync::Arc::new(PoisonTrackedMutex::new(
            receiver,
            RuntimeLockKind::WorkerReaperReceiver,
        ));
        let mut lanes = Vec::with_capacity(lane_count);
        for lane_index in 0..lane_count {
            let receiver = std::sync::Arc::clone(&receiver);
            let runner = std::sync::Arc::clone(&runner);
            let weak_sender = weak_sender.clone();
            let pending = pending.clone();
            let failure = std::sync::Arc::clone(&pending.failure);
            let lane = WorkerRuntime::spawn_observed(
                format!("{thread_prefix}-{lane_index}"),
                0,
                1,
                move |context| loop {
                    pending.failure.check_receiver(false)?;
                    let queued = lock_reaper_receiver(&receiver, &pending.failure)?.recv();
                    let WorkerRuntimeReaperQueuedJob { job, group_id } = match queued {
                        Ok(queued) => queued,
                        Err(_) => return Ok(()),
                    };
                    let reservation = WorkerRuntimeReaperReservation {
                        pending: pending.clone(),
                        group_id,
                        transferred: false,
                        retain_on_panic: true,
                    };
                    if let Some((continuation, reservation)) = runner(
                        job,
                        pending.for_group(group_id),
                        context.clone(),
                        reservation,
                    )? {
                        if !pending.same_owner(&reservation.pending)
                            || reservation.group_id != group_id
                        {
                            drop(continuation);
                            let mismatch = maleicacid_tuner_hal2_common::HalError::internal(
                                maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                                "ワーカー回収の継続予約が元の予約グループと一致しません",
                            );
                            return match reservation.release() {
                                Ok(()) => Err(mismatch),
                                Err(release_error) => Err(
                                    maleicacid_tuner_hal2_common::compose_primary_cleanup_failure(
                                        "継続予約の不一致と返却がともに失敗しました",
                                        mismatch,
                                        release_error,
                                    ),
                                ),
                            };
                        }
                        if let Some(sender) = weak_sender.upgrade() {
                            sender
                                .send(WorkerRuntimeReaperQueuedJob {
                                    job: continuation,
                                    group_id: reservation.group_id,
                                })
                                .map_err(|_| {
                                    maleicacid_tuner_hal2_common::HalError::WorkerReaperUnavailable
                                })?;
                            reservation.transfer();
                        } else {
                            // 最後のqueue ownerが消滅した。worker自体を追加せず終了する。
                            reservation.release()?;
                            return Ok(());
                        }
                    }
                },
                move |terminal| failure.record_terminal(terminal),
            )
            .map_err(|error| maleicacid_tuner_hal2_common::HalError::Io {
                backend: thread_prefix,
                operation: "スレッド生成",
                path: None,
                errno: error.raw_os_error(),
                detail: maleicacid_tuner_hal2_common::HalErrorDetail::new(error.to_string()),
            })?;
            lanes.push(lane);
        }
        Ok(Self {
            lanes: std::sync::Arc::new(lanes),
            sender,
            pending,
        })
    }

    pub fn reserve_pending(
        &self,
        reservations: impl IntoIterator<Item = (K, V)>,
    ) -> Result<WorkerRuntimeReaperReservation<K, V>, maleicacid_tuner_hal2_common::HalError> {
        let group_id = self.pending.reserve_group(reservations)?;
        Ok(WorkerRuntimeReaperReservation {
            pending: self.pending.clone(),
            group_id,
            transferred: false,
            retain_on_panic: false,
        })
    }

    pub fn release_reservation(
        &self,
        reservation: WorkerRuntimeReaperReservation<K, V>,
    ) -> Result<(), maleicacid_tuner_hal2_common::HalError> {
        if !self.pending.same_owner(&reservation.pending) {
            let mismatch = maleicacid_tuner_hal2_common::HalError::internal(
                maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                "ワーカー回収予約は別のキューに属しています",
            );
            return match reservation.release() {
                Ok(()) => Err(mismatch),
                Err(release_error) => Err(
                    maleicacid_tuner_hal2_common::compose_primary_cleanup_failure(
                        "ワーカー回収予約のキュー不一致と元予約の解放がともに失敗しました",
                        mismatch,
                        release_error,
                    ),
                ),
            };
        }
        reservation.release()
    }

    pub fn enqueue_with_reservation(
        &self,
        job: J,
        mut reservation: WorkerRuntimeReaperReservation<K, V>,
    ) -> Result<WorkerRuntimeReaperGroupUpdate<K, V>, maleicacid_tuner_hal2_common::HalError> {
        if !self.pending.same_owner(&reservation.pending) {
            drop(job);
            let mismatch = maleicacid_tuner_hal2_common::HalError::internal(
                maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                "ワーカー回収予約は別のキューに属しています",
            );
            return match reservation.release() {
                Ok(()) => Err(mismatch),
                Err(release_error) => Err(
                    maleicacid_tuner_hal2_common::compose_primary_cleanup_failure(
                        "ワーカー回収投入のキュー不一致と元予約の解放がともに失敗しました",
                        mismatch,
                        release_error,
                    ),
                ),
            };
        }
        let group_id = match self.pending.renew_group_id(reservation.group_id) {
            Ok(group_id) => group_id,
            Err(error) => {
                drop(job);
                return match reservation.release() {
                    Ok(()) => Err(error),
                    Err(release_error) => Err(
                        maleicacid_tuner_hal2_common::compose_primary_cleanup_failure(
                            "ワーカー回収投入の更新と元予約解放がともに失敗しました",
                            error,
                            release_error,
                        ),
                    ),
                };
            }
        };
        reservation.group_id = group_id;
        // group予約が容量を保証するため、別のキュー満杯エラーは生じない。
        match self
            .sender
            .send(WorkerRuntimeReaperQueuedJob { job, group_id })
        {
            Ok(()) => {
                reservation.transfer();
                Ok(WorkerRuntimeReaperGroupUpdate {
                    pending: self.pending.clone(),
                    group_id,
                })
            }
            Err(std::sync::mpsc::SendError(queued)) => {
                drop(queued.job);
                let send_error = maleicacid_tuner_hal2_common::HalError::WorkerReaperUnavailable;
                match reservation.release() {
                    Ok(()) => Err(send_error),
                    Err(release_error) => Err(
                        maleicacid_tuner_hal2_common::compose_primary_cleanup_failure(
                            "ワーカー回収への投入と予約解放がともに失敗しました",
                            send_error,
                            release_error,
                        ),
                    ),
                }
            }
        }
    }

    pub fn enqueue_reserved(
        &self,
        job: J,
        reservations: impl IntoIterator<Item = (K, V)>,
    ) -> Result<(), maleicacid_tuner_hal2_common::HalError> {
        let reservation = match self.reserve_pending(reservations) {
            Ok(reservation) => reservation,
            Err(error) => {
                drop(job);
                return Err(error);
            }
        };
        self.enqueue_with_reservation(job, reservation).map(|_| ())
    }

    pub fn pending_value(
        &self,
        key: &K,
    ) -> Result<Option<V>, maleicacid_tuner_hal2_common::HalError> {
        self.pending.pending_value(key)
    }

    pub fn any_pending<const N: usize>(
        &self,
        keys: [&K; N],
    ) -> Result<bool, maleicacid_tuner_hal2_common::HalError> {
        self.pending.any_pending(keys)
    }

    pub fn try_any_pending<const N: usize>(
        &self,
        keys: [&K; N],
    ) -> Result<Option<bool>, maleicacid_tuner_hal2_common::HalError> {
        self.pending.try_any_pending(keys)
    }

    #[cfg(feature = "test-reaper-state-lock")]
    pub fn with_reaper_state_lock_for_test<T>(
        &self,
        terminal: bool,
        action: impl FnOnce() -> T,
    ) -> Result<T, maleicacid_tuner_hal2_common::HalError> {
        if terminal {
            let _guard = self.pending.failure.terminal_failure.lock().map_err(|_| {
                maleicacid_tuner_hal2_common::HalError::WorkerLockPoisoned {
                    owner: "ワーカー回収終端",
                    lock: maleicacid_tuner_hal2_common::WorkerLockKind::Result,
                }
            })?;
            Ok(action())
        } else {
            let _guard = self.pending.lock_state()?;
            Ok(action())
        }
    }

    pub fn begin_release_wait<const N: usize>(
        &self,
        keys: [&K; N],
    ) -> Result<WorkerReaperReleaseWait<K, V, N>, maleicacid_tuner_hal2_common::HalError> {
        self.pending.begin_release_wait(keys)
    }

    pub fn wait_until_released<const N: usize>(
        &self,
        keys: [&K; N],
        deadline: std::time::Instant,
    ) -> Result<(), maleicacid_tuner_hal2_common::HalError> {
        self.pending.wait_until_released(keys, deadline)
    }
}

/// `WorkerRuntime`が発行する`active` / `reaping`登録簿の正本所有者。
pub struct WorkerRuntimeSupervisor<K, A, R> {
    capacity: usize,
    deadline: std::time::Duration,
    state: PoisonTrackedMutex<WorkerRuntimeSupervisorMaps<K, A, R>>,
    worker: PoisonTrackedMutex<SupervisorWorkerState>,
    worker_context: WorkerContext,
}

enum SupervisorWorkerState {
    NotStarted,
    Running(WorkerRuntime<()>),
    Finished(WorkerTerminalResult<()>),
}

struct WorkerRuntimeSupervisorMaps<K, A, R> {
    active: std::collections::BTreeMap<K, A>,
    reaping: std::collections::BTreeMap<K, R>,
    last_reaped_key: Option<K>,
    starting: std::collections::BTreeMap<K, WorkerRuntimeSupervisorStarting>,
}

impl<K, A, R> Default for WorkerRuntimeSupervisorMaps<K, A, R> {
    fn default() -> Self {
        Self {
            active: std::collections::BTreeMap::new(),
            reaping: std::collections::BTreeMap::new(),
            last_reaped_key: None,
            starting: std::collections::BTreeMap::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WorkerRuntimeSupervisorStartCancellation {
    Stop,
    Reset,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct WorkerRuntimeSupervisorStarting {
    cancellation: Option<WorkerRuntimeSupervisorStartCancellation>,
    restart_requested: bool,
}

impl WorkerRuntimeSupervisorStarting {
    // 停止・リセットの取消種別と再開始要求を同じ状態で更新し、変更時だけ起床させる。
    fn cancel(&mut self, cancellation: WorkerRuntimeSupervisorStartCancellation) -> bool {
        let changed = self.cancellation != Some(cancellation) || self.restart_requested;
        self.cancellation = Some(cancellation);
        self.restart_requested = false;
        changed
    }
}

impl<K: Ord, A, R> WorkerRuntimeSupervisorMaps<K, A, R> {
    fn total_len(&self) -> usize {
        self.active
            .len()
            .saturating_add(self.reaping.len())
            .saturating_add(self.starting.len())
    }
}

/// 監督の本体完了照会。競合中は既存完了ロックの読取り待機だけを許す。
pub enum WorkerBodyCompletionObservation {
    Running,
    Finished,
    Poisoned,
    Contended(WorkerBodyCompletionWait),
}

/// 監督状態のロック外でのみ使用する既存本体完了ロックの読取り待機。
pub struct WorkerBodyCompletionWait {
    completion: std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
}

impl WorkerBodyCompletionWait {
    fn wait_for_unlock(self) {
        // 値も汚染もここでは確定しない。待機後に現行の所有状態と同じロックを再照会する。
        match self.completion.0.lock() {
            Ok(guard) => drop(guard),
            Err(poisoned) => drop(poisoned),
        }
    }
}

pub trait WorkerRuntimeSupervisorActiveEntry {
    fn supervisor_body_completion(&self) -> WorkerBodyCompletionObservation;
    fn supervisor_request_stop(&self);
}

pub trait WorkerRuntimeSupervisorReapingEntry<K, A>: Sized {
    type DeadlineTarget: Copy;

    fn from_terminal(key: K, active: A) -> Self;
    fn from_stop(key: K, active: A) -> Self;
    fn from_reset(key: K, active: A) -> Self;
    fn supervisor_is_finished(
        &self,
        deadline: Option<std::time::Instant>,
    ) -> Result<bool, WorkerRuntimeOwnerFailure>;
    /// 再開始要求が実際に変更された場合だけtrueを返す。
    fn supervisor_set_restart_requested(&mut self, requested: bool) -> bool;
    fn supervisor_deadline_reported(&self) -> bool;
    fn supervisor_mark_deadline_reported(&mut self);
    fn supervisor_transferred_at(&self) -> std::time::Instant;
    fn supervisor_deadline_target(&self) -> Self::DeadlineTarget;
}

/// 回収中の実entryからだけ取得できる、ドメイン固有の読取り証跡。
pub trait WorkerRuntimeSupervisorReapingEvidence {
    type Evidence;
    fn supervisor_reaping_evidence(&self) -> Self::Evidence;
}

/// 停止移管済みの実entryを監督が照会した結果。列挙値から生成できない。
/// ```compile_fail
/// use maleicacid_tuner_hal2_control_core::WorkerRuntimeSupervisorStopReceipt;
/// let _ = WorkerRuntimeSupervisorStopReceipt(());
/// ```
#[must_use]
pub struct WorkerRuntimeSupervisorStopReceipt<E>(E);

impl<E> WorkerRuntimeSupervisorStopReceipt<E> {
    pub fn into_evidence(self) -> E {
        self.0
    }
}

pub trait WorkerRuntimeSupervisorStartOperation<A> {
    fn start(self) -> Result<A, maleicacid_tuner_hal2_common::HalError>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorkerRuntimeSupervisorStartDisposition {
    Started,
    Active,
    StartPending,
    ReapingPending,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorkerRuntimeSupervisorStopDisposition {
    Complete,
    StartPending,
    ReapingPending,
}

pub enum WorkerRuntimeSupervisorAction<R, T> {
    Completed(R),
    Deadline(T),
    PendingFailure {
        target: T,
        error: WorkerRuntimeOwnerFailure,
        deadline_reached: bool,
    },
}

pub type WorkerRuntimeSupervisorActionPoll<R, T> = (
    Option<WorkerRuntimeSupervisorAction<R, T>>,
    Option<std::time::Instant>,
);

impl<K, A, R> WorkerRuntimeSupervisor<K, A, R> {
    fn new(capacity: usize, deadline: std::time::Duration) -> Self {
        Self {
            capacity: capacity.max(1),
            deadline,
            state: PoisonTrackedMutex::new(
                WorkerRuntimeSupervisorMaps::default(),
                RuntimeLockKind::SupervisorState,
            ),
            worker: PoisonTrackedMutex::new(
                SupervisorWorkerState::NotStarted,
                RuntimeLockKind::SupervisorWorker,
            ),
            worker_context: WorkerContext::new(),
        }
    }

    fn lock_supervisor_state(
        &self,
    ) -> Result<
        std::sync::MutexGuard<'_, WorkerRuntimeSupervisorMaps<K, A, R>>,
        maleicacid_tuner_hal2_common::HalError,
    > {
        self.state
            .lock()
            .map_err(maleicacid_tuner_hal2_common::HalError::LockPoisoned)
    }

    pub fn notify_worker(&self) {
        self.worker_context.wake.notify();
    }

    pub fn start_supervised<O>(
        &self,
        key: K,
        operation: O,
    ) -> Result<WorkerRuntimeSupervisorStartDisposition, maleicacid_tuner_hal2_common::HalError>
    where
        K: Ord + Copy,
        A: WorkerRuntimeSupervisorActiveEntry,
        R: WorkerRuntimeSupervisorReapingEntry<K, A>,
        O: WorkerRuntimeSupervisorStartOperation<A>,
    {
        use maleicacid_tuner_hal2_common::{HalError, HalInternalKind};
        loop {
            {
                let worker_slot = self.worker.lock().map_err(HalError::LockPoisoned)?;
                let observation = match &*worker_slot {
                    SupervisorWorkerState::Running(worker) => worker.observe_body_completion(),
                    SupervisorWorkerState::Finished(_) => WorkerBodyCompletionObservation::Finished,
                    SupervisorWorkerState::NotStarted => WorkerBodyCompletionObservation::Running,
                };
                match observation {
                    WorkerBodyCompletionObservation::Running => {}
                    WorkerBodyCompletionObservation::Contended(wait) => {
                        drop(worker_slot);
                        wait.wait_for_unlock();
                        continue;
                    }
                    WorkerBodyCompletionObservation::Poisoned => {
                        return Err(WorkerRuntimeOwnerFailure::CompletionLockPoison
                            .into_hal("監督ワーカー"));
                    }
                    WorkerBodyCompletionObservation::Finished => {
                        return Err(HalError::cleanup_failed(
                            "監督ワーカー",
                            "監督ワーカーは処理を終了しています",
                        ));
                    }
                }
            }
            let mut state = self.lock_supervisor_state()?;
            if let Some(active) = state.active.get(&key) {
                match active.supervisor_body_completion() {
                    WorkerBodyCompletionObservation::Running => {
                        return Ok(WorkerRuntimeSupervisorStartDisposition::Active);
                    }
                    WorkerBodyCompletionObservation::Contended(wait) => {
                        drop(state);
                        wait.wait_for_unlock();
                        continue;
                    }
                    WorkerBodyCompletionObservation::Finished
                    | WorkerBodyCompletionObservation::Poisoned => {
                        let active = state.active.remove(&key).ok_or_else(|| {
                            HalError::internal(
                                HalInternalKind::InvariantViolation,
                                "完了済み監督ワーカーが回収移管前に消失しました",
                            )
                        })?;
                        let mut reaping = R::from_terminal(key, active);
                        reaping.supervisor_set_restart_requested(true);
                        state.reaping.insert(key, reaping);
                        drop(state);
                        self.worker_context.wake.notify();
                        return Ok(WorkerRuntimeSupervisorStartDisposition::ReapingPending);
                    }
                }
            }
            if let Some(reaping) = state.reaping.get_mut(&key) {
                let changed = reaping.supervisor_set_restart_requested(true);
                drop(state);
                if changed {
                    self.worker_context.wake.notify();
                }
                return Ok(WorkerRuntimeSupervisorStartDisposition::ReapingPending);
            }
            if let Some(starting) = state.starting.get_mut(&key) {
                if starting.cancellation.is_some() {
                    starting.restart_requested = true;
                    return Ok(WorkerRuntimeSupervisorStartDisposition::StartPending);
                }
                return Ok(WorkerRuntimeSupervisorStartDisposition::Active);
            }
            if state.total_len() >= self.capacity {
                return Err(HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "監督ワーカーの容量を使い切っています",
                ));
            }
            state.starting.insert(
                key,
                WorkerRuntimeSupervisorStarting {
                    cancellation: None,
                    restart_requested: false,
                },
            );
            break;
        }

        let active = match operation.start() {
            Ok(active) => active,
            Err(primary) => {
                let mut state = self.lock_supervisor_state()?;
                if state.starting.remove(&key).is_none() {
                    return Err(
                        maleicacid_tuner_hal2_common::compose_primary_cleanup_failure(
                            "監督ワーカー開始失敗後の開始状態回収にも失敗しました",
                            primary,
                            HalError::internal(
                                HalInternalKind::InvariantViolation,
                                "監督ワーカー開始中状態が見つかりません",
                            ),
                        ),
                    );
                }
                drop(state);
                self.worker_context.wake.notify();
                return Err(primary);
            }
        };

        let mut state = self.lock_supervisor_state()?;
        let Some(starting) = state.starting.remove(&key) else {
            active.supervisor_request_stop();
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "監督ワーカー開始完了時に開始中状態が見つかりません",
            ));
        };
        if state.active.contains_key(&key) || state.reaping.contains_key(&key) {
            active.supervisor_request_stop();
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "監督ワーカー開始完了時の所有状態が競合しています",
            ));
        }

        let disposition = match starting.cancellation {
            None => {
                state.active.insert(key, active);
                WorkerRuntimeSupervisorStartDisposition::Started
            }
            Some(WorkerRuntimeSupervisorStartCancellation::Stop) => {
                active.supervisor_request_stop();
                let mut reaping = R::from_stop(key, active);
                reaping.supervisor_set_restart_requested(starting.restart_requested);
                state.reaping.insert(key, reaping);
                WorkerRuntimeSupervisorStartDisposition::ReapingPending
            }
            Some(WorkerRuntimeSupervisorStartCancellation::Reset) => {
                active.supervisor_request_stop();
                let mut reaping = R::from_reset(key, active);
                reaping.supervisor_set_restart_requested(starting.restart_requested);
                state.reaping.insert(key, reaping);
                WorkerRuntimeSupervisorStartDisposition::ReapingPending
            }
        };
        drop(state);
        self.worker_context.wake.notify();
        Ok(disposition)
    }

    pub fn request_supervised_stop(
        &self,
        key: K,
    ) -> Result<WorkerRuntimeSupervisorStopDisposition, maleicacid_tuner_hal2_common::HalError>
    where
        K: Ord + Copy,
        A: WorkerRuntimeSupervisorActiveEntry,
        R: WorkerRuntimeSupervisorReapingEntry<K, A>,
    {
        Ok(self
            .request_supervised_stop_locked(key, self.lock_supervisor_state()?, |_| ())
            .0)
    }

    /// 回収待機の照会から、状態ロックを待たずに既存の停止遷移を行う。
    pub fn try_request_supervised_stop(
        &self,
        key: K,
    ) -> Result<
        Option<WorkerRuntimeSupervisorStopDisposition>,
        maleicacid_tuner_hal2_common::HalError,
    >
    where
        K: Ord + Copy,
        A: WorkerRuntimeSupervisorActiveEntry,
        R: WorkerRuntimeSupervisorReapingEntry<K, A>,
    {
        self.try_request_supervised_stop_observed(key, |_| ())
            .map(|result| result.map(|(disposition, ())| disposition))
    }

    /// 停止移管と同じ監督状態ロック区間で、実回収中entryの証跡を取得する。
    /// 開始中・ロック競合・既にentryが取り出された場合には移管証跡を発行しない。
    pub fn try_request_supervised_stop_receipt(
        &self,
        key: K,
    ) -> Result<
        Option<WorkerRuntimeSupervisorStopReceipt<R::Evidence>>,
        maleicacid_tuner_hal2_common::HalError,
    >
    where
        K: Ord + Copy,
        A: WorkerRuntimeSupervisorActiveEntry,
        R: WorkerRuntimeSupervisorReapingEntry<K, A> + WorkerRuntimeSupervisorReapingEvidence,
    {
        self.try_request_supervised_stop_observed(key, |entry| {
            entry.map(|entry| {
                WorkerRuntimeSupervisorStopReceipt(entry.supervisor_reaping_evidence())
            })
        })
        .map(|result| result.and_then(|(_, receipt)| receipt))
    }

    fn try_request_supervised_stop_observed<T>(
        &self,
        key: K,
        observe: impl FnOnce(Option<&R>) -> T,
    ) -> Result<
        Option<(WorkerRuntimeSupervisorStopDisposition, T)>,
        maleicacid_tuner_hal2_common::HalError,
    >
    where
        K: Ord + Copy,
        A: WorkerRuntimeSupervisorActiveEntry,
        R: WorkerRuntimeSupervisorReapingEntry<K, A>,
    {
        let Some(state) = self
            .state
            .try_lock()
            .map_err(maleicacid_tuner_hal2_common::HalError::LockPoisoned)?
        else {
            return Ok(None);
        };
        Ok(Some(
            self.request_supervised_stop_locked(key, state, observe),
        ))
    }

    fn request_supervised_stop_locked<T>(
        &self,
        key: K,
        mut state: std::sync::MutexGuard<'_, WorkerRuntimeSupervisorMaps<K, A, R>>,
        observe: impl FnOnce(Option<&R>) -> T,
    ) -> (WorkerRuntimeSupervisorStopDisposition, T)
    where
        K: Ord + Copy,
        A: WorkerRuntimeSupervisorActiveEntry,
        R: WorkerRuntimeSupervisorReapingEntry<K, A>,
    {
        let (disposition, changed) = if let Some(starting) = state.starting.get_mut(&key) {
            (
                WorkerRuntimeSupervisorStopDisposition::StartPending,
                starting.cancel(WorkerRuntimeSupervisorStartCancellation::Stop),
            )
        } else if let Some(reaping) = state.reaping.get_mut(&key) {
            (
                WorkerRuntimeSupervisorStopDisposition::ReapingPending,
                reaping.supervisor_set_restart_requested(false),
            )
        } else if let Some(active) = state.active.remove(&key) {
            active.supervisor_request_stop();
            state.reaping.insert(key, R::from_stop(key, active));
            (WorkerRuntimeSupervisorStopDisposition::ReapingPending, true)
        } else {
            (WorkerRuntimeSupervisorStopDisposition::Complete, false)
        };
        let evidence = observe(
            if disposition == WorkerRuntimeSupervisorStopDisposition::ReapingPending {
                state.reaping.get(&key)
            } else {
                None
            },
        );
        drop(state);
        if changed {
            self.worker_context.wake.notify();
        }
        (disposition, evidence)
    }

    pub fn request_supervised_reset(&self) -> Result<(), maleicacid_tuner_hal2_common::HalError>
    where
        K: Ord + Copy,
        A: WorkerRuntimeSupervisorActiveEntry,
        R: WorkerRuntimeSupervisorReapingEntry<K, A>,
    {
        let mut state = self.lock_supervisor_state()?;
        let mut changed = false;
        for starting in state.starting.values_mut() {
            changed |= starting.cancel(WorkerRuntimeSupervisorStartCancellation::Reset);
        }
        for reaping in state.reaping.values_mut() {
            changed |= reaping.supervisor_set_restart_requested(false);
        }
        let active = core::mem::take(&mut state.active);
        changed |= !active.is_empty();
        for (key, worker) in active {
            worker.supervisor_request_stop();
            state.reaping.insert(key, R::from_reset(key, worker));
        }
        drop(state);
        if changed {
            self.worker_context.wake.notify();
        }
        Ok(())
    }

    pub fn take_supervisor_action(
        &self,
    ) -> Result<
        WorkerRuntimeSupervisorActionPoll<R, R::DeadlineTarget>,
        maleicacid_tuner_hal2_common::HalError,
    >
    where
        K: Ord + Copy,
        A: WorkerRuntimeSupervisorActiveEntry,
        R: WorkerRuntimeSupervisorReapingEntry<K, A>,
    {
        let mut state = self.lock_supervisor_state()?;
        loop {
            if let Some(key) = state.active.iter().find_map(|(key, active)| {
                matches!(
                    active.supervisor_body_completion(),
                    WorkerBodyCompletionObservation::Finished
                        | WorkerBodyCompletionObservation::Poisoned
                )
                .then_some(*key)
            }) {
                let Some(active) = state.active.remove(&key) else {
                    continue;
                };
                state.reaping.insert(key, R::from_terminal(key, active));
                continue;
            }
            use std::ops::Bound::{Excluded, Unbounded};
            let deadline_due = |reaping: &R| {
                !reaping.supervisor_deadline_reported()
                    && reaping.supervisor_transferred_at().elapsed() >= self.deadline
            };
            let poll = |(key, reaping): (&K, &R)| match reaping.supervisor_is_finished(
                if reaping.supervisor_deadline_reported() {
                    None
                } else {
                    reaping
                        .supervisor_transferred_at()
                        .checked_add(self.deadline)
                },
            ) {
                Ok(false) if !deadline_due(reaping) => None,
                result => Some((*key, result)),
            };
            // 期限到来を優先し、それ以外は直前に処理したkeyの次から巡回する。
            // 観測失敗を消費した票は必ず通知し、同じ票の再試行で他票を飢餓させない。
            let reaped = state
                .reaping
                .iter()
                .filter(|(_, entry)| deadline_due(entry))
                .find_map(poll)
                .or_else(|| match state.last_reaped_key {
                    Some(key) => state
                        .reaping
                        .range((Excluded(key), Unbounded))
                        .chain(state.reaping.range(..=key))
                        .find_map(poll),
                    None => state.reaping.iter().find_map(poll),
                });
            if let Some((key, result)) = reaped {
                state.last_reaped_key = Some(key);
                if result == Ok(true) {
                    let Some(reaping) = state.reaping.remove(&key) else {
                        continue;
                    };
                    if state.reaping.is_empty() {
                        state.last_reaped_key = None;
                    }
                    return Ok((
                        Some(WorkerRuntimeSupervisorAction::Completed(reaping)),
                        None,
                    ));
                }
                let Some(reaping) = state.reaping.get_mut(&key) else {
                    continue;
                };
                let deadline_reached = deadline_due(reaping);
                if deadline_reached {
                    reaping.supervisor_mark_deadline_reported();
                }
                let target = reaping.supervisor_deadline_target();
                match result {
                    Err(error) => {
                        let poll = std::time::Duration::from_millis(WORKER_REAPER_WAIT_POLL_MS);
                        let wait = state
                            .reaping
                            .values()
                            .filter(|entry| !entry.supervisor_deadline_reported())
                            .map(|entry| {
                                self.deadline
                                    .saturating_sub(entry.supervisor_transferred_at().elapsed())
                            })
                            .fold(poll, std::time::Duration::min);
                        return Ok((
                            Some(WorkerRuntimeSupervisorAction::PendingFailure {
                                target,
                                error,
                                deadline_reached,
                            }),
                            std::time::Instant::now().checked_add(wait),
                        ));
                    }
                    Ok(false) => {
                        return Ok((Some(WorkerRuntimeSupervisorAction::Deadline(target)), None))
                    }
                    // Ok(true)は直前の分岐で回収票を除去し、必ずreturnまたはcontinueする。
                    Ok(true) => unreachable!(),
                }
            }
            let next_wait = state
                .reaping
                .values()
                .filter(|reaping| !reaping.supervisor_deadline_reported())
                .map(|reaping| {
                    self.deadline
                        .saturating_sub(reaping.supervisor_transferred_at().elapsed())
                })
                .min();
            // 本体完了通知はnative joinより前に届く。回収義務が残る間だけ
            // 既存の有界監視周期で物理join完了を再観測する。
            let next_wait = if state.reaping.is_empty() {
                next_wait
            } else {
                let poll = std::time::Duration::from_millis(WORKER_REAPER_WAIT_POLL_MS);
                Some(next_wait.map_or(poll, |wait| wait.min(poll)))
            };
            return Ok((
                None,
                next_wait.and_then(|wait| std::time::Instant::now().checked_add(wait)),
            ));
        }
    }

    pub fn start_worker(
        &self,
        name: &'static str,
        run: impl FnOnce(WorkerContext) -> Result<(), maleicacid_tuner_hal2_common::HalError>
            + Send
            + 'static,
        terminal_observer: impl FnOnce(&WorkerTerminalResult<()>) + Send + 'static,
    ) -> Result<(), maleicacid_tuner_hal2_common::HalError> {
        use maleicacid_tuner_hal2_common::{HalError, HalErrorDetail, HalInvalidStateKind};
        let mut slot = self.worker.lock().map_err(HalError::LockPoisoned)?;
        if !matches!(*slot, SupervisorWorkerState::NotStarted) {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "監督ワーカーは既に登録されています",
            ));
        }
        let worker = WorkerRuntime::spawn_with_context(
            name.to_owned(),
            0,
            1,
            self.worker_context.clone(),
            run,
            terminal_observer,
            || {},
        )
        .map_err(|error| HalError::Io {
            backend: name,
            operation: "スレッド生成",
            path: None,
            errno: error.raw_os_error(),
            detail: HalErrorDetail::new(error.to_string()),
        })?;
        *slot = SupervisorWorkerState::Running(worker);
        Ok(())
    }

    pub fn worker_terminal_result(
        &self,
    ) -> Result<Option<WorkerTerminalResult<()>>, maleicacid_tuner_hal2_common::HalError> {
        use maleicacid_tuner_hal2_common::HalError;
        let mut slot = self.worker.lock().map_err(HalError::LockPoisoned)?;
        let finished = match &*slot {
            SupervisorWorkerState::Running(worker) => worker
                .is_finished()
                .map_err(|error| error.into_hal("supervisor worker"))?,
            _ => false,
        };
        if finished {
            if let SupervisorWorkerState::Running(worker) =
                std::mem::replace(&mut *slot, SupervisorWorkerState::NotStarted)
            {
                let mut pending = None;
                *slot = SupervisorWorkerState::Finished(worker.join(|error| pending = Some(error)));
                if let Some(error) = pending {
                    return Err(error.into_hal("supervisor worker"));
                }
            }
        }
        match &*slot {
            SupervisorWorkerState::Finished(result) => Ok(Some(result.clone())),
            SupervisorWorkerState::Running(_) => Ok(None),
            SupervisorWorkerState::NotStarted => Err(HalError::NotInitialized {
                resource: "監督ワーカー",
            }),
        }
    }
}

impl<K, A, R> Drop for WorkerRuntimeSupervisor<K, A, R> {
    fn drop(&mut self) {
        self.worker_context
            .stop
            .store(true, std::sync::atomic::Ordering::Release);
        self.worker_context.wake.notify();
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorkerStopReason {
    ExplicitClose,
    Reconfigure,
    OwnerLoss,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorkerRuntimeFailureKind {
    SignalPoisoned,
    BackendFailed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorkerFailureDomain {
    Signal,
    Backend,
}

impl WorkerFailureDomain {
    pub const fn runtime_failure_kind(self) -> WorkerRuntimeFailureKind {
        match self {
            WorkerFailureDomain::Signal => WorkerRuntimeFailureKind::SignalPoisoned,
            WorkerFailureDomain::Backend => WorkerRuntimeFailureKind::BackendFailed,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorkerExit {
    Normal,
    StopRequested(WorkerStopReason),
    RuntimeFailure(WorkerRuntimeFailureKind),
    PanicOrJoinFailure,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FmqObjectKind {
    Filter,
    DvrRecord,
    DvrPlayback,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FmqDeliveryPhase {
    CapacityCheck,
    Write,
    Wake,
}

use maleicacid_tuner_hal2_common::FmqFailureKind;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FmqDeliveryAction {
    Continue,
    WakePending,
    Overflow,
    RuntimeFailed(FmqFailureKind),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FmqDeliveryResult {
    pub object_kind: FmqObjectKind,
    pub phase: FmqDeliveryPhase,
    pub bytes: usize,
    pub action: FmqDeliveryAction,
}

pub struct FmqDeliveryTxn {
    object_kind: FmqObjectKind,
    phase: FmqDeliveryPhase,
}

impl FmqDeliveryTxn {
    pub fn new(object_kind: FmqObjectKind) -> Self {
        Self {
            object_kind,
            phase: FmqDeliveryPhase::CapacityCheck,
        }
    }

    pub fn commit_payload(
        self,
        expected_bytes: usize,
        write_result: Result<usize, FmqFailureKind>,
        wake: impl FnOnce() -> Result<(), FmqFailureKind>,
    ) -> FmqDeliveryResult {
        let written_bytes = match write_result {
            Ok(written_bytes) if written_bytes == expected_bytes => written_bytes,
            Ok(_) => {
                return FmqDeliveryResult {
                    object_kind: self.object_kind,
                    phase: FmqDeliveryPhase::Write,
                    bytes: 0,
                    action: FmqDeliveryAction::RuntimeFailed(FmqFailureKind::ShortWrite),
                };
            }
            Err(err) => {
                return FmqDeliveryResult {
                    object_kind: self.object_kind,
                    phase: FmqDeliveryPhase::Write,
                    bytes: 0,
                    action: FmqDeliveryAction::RuntimeFailed(err),
                };
            }
        };

        // write失敗・short writeでは未確定データを起床通知しない。
        match wake() {
            Ok(()) => FmqDeliveryResult {
                object_kind: self.object_kind,
                phase: FmqDeliveryPhase::Wake,
                bytes: written_bytes,
                action: FmqDeliveryAction::Continue,
            },
            Err(err) => FmqDeliveryResult {
                object_kind: self.object_kind,
                phase: FmqDeliveryPhase::Wake,
                bytes: written_bytes,
                action: if err == FmqFailureKind::EventFlagWakeFailed {
                    FmqDeliveryAction::WakePending
                } else {
                    FmqDeliveryAction::RuntimeFailed(err)
                },
            },
        }
    }

    pub fn overflow(self) -> FmqDeliveryResult {
        FmqDeliveryResult {
            object_kind: self.object_kind,
            phase: self.phase,
            bytes: 0,
            action: FmqDeliveryAction::Overflow,
        }
    }
}

#[cfg(test)]
mod tests {
    impl super::WorkerRuntimeSupervisorActiveEntry for () {
        fn supervisor_body_completion(&self) -> super::WorkerBodyCompletionObservation {
            super::WorkerBodyCompletionObservation::Finished
        }

        fn supervisor_request_stop(&self) {}
    }

    impl super::WorkerRuntimeSupervisorReapingEntry<u32, ()> for () {
        type DeadlineTarget = ();

        fn from_terminal(_key: u32, _active: ()) -> Self {}

        fn from_stop(_key: u32, _active: ()) -> Self {}

        fn from_reset(_key: u32, _active: ()) -> Self {}

        fn supervisor_is_finished(
            &self,
            _deadline: Option<std::time::Instant>,
        ) -> Result<bool, super::WorkerRuntimeOwnerFailure> {
            Ok(true)
        }

        fn supervisor_set_restart_requested(&mut self, _requested: bool) -> bool {
            false
        }

        fn supervisor_deadline_reported(&self) -> bool {
            false
        }

        fn supervisor_mark_deadline_reported(&mut self) {}

        fn supervisor_transferred_at(&self) -> std::time::Instant {
            std::time::Instant::now()
        }

        fn supervisor_deadline_target(&self) -> Self::DeadlineTarget {}
    }

    struct ImmediateSupervisorStart;

    impl super::WorkerRuntimeSupervisorStartOperation<()> for ImmediateSupervisorStart {
        fn start(self) -> Result<(), maleicacid_tuner_hal2_common::HalError> {
            Ok(())
        }
    }

    struct BlockingSupervisorStart {
        started: std::sync::mpsc::Sender<()>,
        release: std::sync::mpsc::Receiver<bool>,
    }

    impl super::WorkerRuntimeSupervisorStartOperation<()> for BlockingSupervisorStart {
        fn start(self) -> Result<(), maleicacid_tuner_hal2_common::HalError> {
            self.started.send(()).unwrap();
            if self.release.recv().unwrap() {
                Ok(())
            } else {
                Err(maleicacid_tuner_hal2_common::HalError::internal(
                    maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                    "監督ワーカー開始失敗を注入しました",
                ))
            }
        }
    }

    #[derive(Debug, Default, Eq, PartialEq)]
    struct SupervisorTestReaping {
        restart_requested: bool,
    }

    impl super::WorkerRuntimeSupervisorReapingEntry<u32, ()> for SupervisorTestReaping {
        type DeadlineTarget = ();

        fn from_terminal(_key: u32, _active: ()) -> Self {
            Self::default()
        }

        fn from_stop(_key: u32, _active: ()) -> Self {
            Self::default()
        }

        fn from_reset(_key: u32, _active: ()) -> Self {
            Self::default()
        }

        fn supervisor_is_finished(
            &self,
            _deadline: Option<std::time::Instant>,
        ) -> Result<bool, super::WorkerRuntimeOwnerFailure> {
            Ok(true)
        }

        fn supervisor_set_restart_requested(&mut self, requested: bool) -> bool {
            std::mem::replace(&mut self.restart_requested, requested) != requested
        }

        fn supervisor_deadline_reported(&self) -> bool {
            false
        }

        fn supervisor_mark_deadline_reported(&mut self) {}

        fn supervisor_transferred_at(&self) -> std::time::Instant {
            std::time::Instant::now()
        }

        fn supervisor_deadline_target(&self) -> Self::DeadlineTarget {}
    }

    #[test]
    fn reaper_observer_is_read_only_and_reservation_owner_updates_group() {
        use std::sync::Arc;
        let queue = WorkerRuntime::start_reaper_queue(
            1,
            "test-reaper-observer",
            Arc::new(|_: (), _, _| ()),
        )
        .unwrap();
        let observer = queue.clone();
        let old = queue.reserve_pending([(7u32, 11u32), (8, 11)]).unwrap();
        assert_eq!(observer.pending_value(&7).unwrap(), Some(11));
        queue.release_reservation(old).unwrap();

        let mut current = queue.reserve_pending([(7, 11), (8, 11)]).unwrap();
        // 以前と同一のキー・値を観測しても、変更は現groupの予約所有者だけが行う。
        assert_eq!(observer.pending_value(&7).unwrap(), Some(11));
        current.update_group_value(22).unwrap();
        assert_eq!(observer.pending_value(&7).unwrap(), Some(22));
        assert_eq!(observer.pending_value(&8).unwrap(), Some(22));
        queue.release_reservation(current).unwrap();
        assert_eq!(observer.pending_value(&7).unwrap(), None);
    }

    #[test]
    fn stop_during_start_is_distinct_from_reaper_ownership() {
        use std::sync::{mpsc, Arc};
        let supervisor = Arc::new(super::WorkerRuntime::supervisor::<
            u32,
            (),
            SupervisorTestReaping,
        >(2, std::time::Duration::from_secs(1)));
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let worker_supervisor = Arc::clone(&supervisor);
        let worker = std::thread::spawn(move || {
            worker_supervisor.start_supervised(
                9,
                BlockingSupervisorStart {
                    started: started_tx,
                    release: release_rx,
                },
            )
        });
        started_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap();
        assert_eq!(
            supervisor.request_supervised_stop(9).unwrap(),
            super::WorkerRuntimeSupervisorStopDisposition::StartPending
        );
        release_tx.send(true).unwrap();
        assert_eq!(
            worker.join().unwrap().unwrap(),
            super::WorkerRuntimeSupervisorStartDisposition::ReapingPending
        );
        assert!(matches!(
            supervisor.take_supervisor_action().unwrap().0,
            Some(super::WorkerRuntimeSupervisorAction::Completed(
                SupervisorTestReaping {
                    restart_requested: false
                }
            ))
        ));
    }

    #[test]
    fn repeated_start_pending_stop_does_not_wake_supervisor() {
        use super::{
            WorkerRuntimeSupervisorAction,
            WorkerRuntimeSupervisorStartCancellation as Cancellation,
            WorkerRuntimeSupervisorStartDisposition as Start,
            WorkerRuntimeSupervisorStopDisposition as Stop,
        };
        use std::sync::{mpsc, Arc};
        use std::time::{Duration, Instant};

        let supervisor = Arc::new(WorkerRuntime::supervisor::<u32, (), SupervisorTestReaping>(
            2,
            Duration::from_secs(2),
        ));
        let (scan_tx, scan_rx) = mpsc::channel();
        let observed = Arc::downgrade(&supervisor);
        supervisor
            .start_worker(
                "監督の重複起床試験",
                move |ctx| {
                    while !ctx.stop_requested() {
                        let Some(supervisor) = observed.upgrade() else {
                            break;
                        };
                        let (action, deadline) = supervisor.take_supervisor_action()?;
                        drop(supervisor);
                        scan_tx.send(action).unwrap();
                        ctx.wait_until(deadline);
                    }
                    Ok(())
                },
                |_| {},
            )
            .unwrap();
        assert!(scan_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .is_none());

        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let starter = supervisor.clone();
        let start = std::thread::spawn(move || {
            starter.start_supervised(
                1,
                BlockingSupervisorStart {
                    started: started_tx,
                    release: release_rx,
                },
            )
        });
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(
            supervisor.request_supervised_stop(1).unwrap(),
            Stop::StartPending
        );
        assert!(scan_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .is_none());

        // 開始を100ms保留したまま実停止照会を繰り返す。監督の実走査は増えない。
        let deadline = Instant::now() + Duration::from_millis(100);
        let mut polls = 0;
        while Instant::now() < deadline {
            if let Some(disposition) = supervisor.try_request_supervised_stop(1).unwrap() {
                assert_eq!(disposition, Stop::StartPending);
                polls += 1;
            }
            std::thread::yield_now();
        }
        let mut duplicate_scans = 0;
        while scan_rx.recv_timeout(Duration::from_millis(20)).is_ok() {
            duplicate_scans += 1;
        }

        // 同じ開始票で新たに要求された再開始の解除、Reset→Stopの変更は起床を失わない。
        assert_eq!(
            supervisor
                .start_supervised(1, ImmediateSupervisorStart)
                .unwrap(),
            Start::StartPending
        );
        assert!(supervisor.lock_supervisor_state().unwrap().starting[&1].restart_requested);
        assert_eq!(
            supervisor.request_supervised_stop(1).unwrap(),
            Stop::StartPending
        );
        assert!(scan_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .is_none());
        assert!(!supervisor.lock_supervisor_state().unwrap().starting[&1].restart_requested);

        supervisor.request_supervised_reset().unwrap();
        assert!(scan_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .is_none());
        assert_eq!(
            supervisor.lock_supervisor_state().unwrap().starting[&1].cancellation,
            Some(Cancellation::Reset)
        );
        supervisor.request_supervised_reset().unwrap();
        let duplicate_reset = scan_rx.recv_timeout(Duration::from_millis(20)).is_ok();
        // Reset後の再開始要求も、再度のResetで解除して起床させる。
        assert_eq!(
            supervisor
                .start_supervised(1, ImmediateSupervisorStart)
                .unwrap(),
            Start::StartPending
        );
        supervisor.request_supervised_reset().unwrap();
        assert!(scan_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .is_none());
        assert!(!supervisor.lock_supervisor_state().unwrap().starting[&1].restart_requested);

        assert_eq!(
            supervisor.request_supervised_stop(1).unwrap(),
            Stop::StartPending
        );
        assert!(scan_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .is_none());
        assert_eq!(
            supervisor.lock_supervisor_state().unwrap().starting[&1].cancellation,
            Some(Cancellation::Stop)
        );
        release_tx.send(true).unwrap();
        assert_eq!(start.join().unwrap().unwrap(), Start::ReapingPending);
        assert!(matches!(
            scan_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            Some(WorkerRuntimeSupervisorAction::Completed(
                SupervisorTestReaping {
                    restart_requested: false
                }
            ))
        ));

        // 通常の開始完了による通知は従来どおり走査へ渡る。
        assert_eq!(
            supervisor
                .start_supervised(2, ImmediateSupervisorStart)
                .unwrap(),
            Start::Started
        );
        assert!(matches!(
            scan_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            Some(WorkerRuntimeSupervisorAction::Completed(_))
        ));
        if let super::SupervisorWorkerState::Running(worker) = &*supervisor.worker.lock().unwrap() {
            worker.request_stop();
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while supervisor.worker_terminal_result().unwrap().is_none() {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        eprintln!("開始中の停止照会={polls}, 重複走査={duplicate_scans}");
        assert!(polls > 0);
        assert_eq!(
            duplicate_scans, 0,
            "確定した取消しの再照会で監督が起床しました"
        );
        assert!(!duplicate_reset, "変更のないリセットで監督が起床しました");
    }

    #[test]
    fn reaping_restart_stop_and_reset_wake_only_on_change() {
        use super::{
            WorkerRuntimeSupervisorAction, WorkerRuntimeSupervisorStartDisposition as Start,
            WorkerRuntimeSupervisorStopDisposition as Stop, WorkerWake,
        };
        use std::sync::atomic::Ordering;
        let supervisor = WorkerRuntime::supervisor::<u32, (), SupervisorTestReaping>(
            2,
            std::time::Duration::from_secs(2),
        );
        // 監督をまだ開始していない状態で正規wakeそのものを観測・消費する。
        let consume_wake = || {
            supervisor
                .worker_context
                .wake
                .state
                .fetch_and(!WorkerWake::PENDING, Ordering::AcqRel)
                & WorkerWake::PENDING
                != 0
        };
        assert_eq!(
            supervisor
                .start_supervised(1, ImmediateSupervisorStart)
                .unwrap(),
            Start::Started
        );
        assert!(consume_wake());
        assert_eq!(
            supervisor.request_supervised_stop(1).unwrap(),
            Stop::ReapingPending
        );
        assert!(consume_wake());
        assert_eq!(
            supervisor.request_supervised_stop(1).unwrap(),
            Stop::ReapingPending
        );
        assert!(!consume_wake());

        assert_eq!(
            supervisor
                .start_supervised(1, ImmediateSupervisorStart)
                .unwrap(),
            Start::ReapingPending
        );
        assert!(consume_wake());
        assert_eq!(
            supervisor
                .start_supervised(1, ImmediateSupervisorStart)
                .unwrap(),
            Start::ReapingPending
        );
        assert!(!consume_wake());
        assert_eq!(
            supervisor.request_supervised_stop(1).unwrap(),
            Stop::ReapingPending
        );
        assert!(consume_wake());
        assert_eq!(
            supervisor.request_supervised_stop(1).unwrap(),
            Stop::ReapingPending
        );
        assert!(!consume_wake());

        assert_eq!(
            supervisor
                .start_supervised(1, ImmediateSupervisorStart)
                .unwrap(),
            Start::ReapingPending
        );
        assert!(consume_wake());
        supervisor.request_supervised_reset().unwrap();
        assert!(consume_wake());
        supervisor.request_supervised_reset().unwrap();
        assert!(!consume_wake());
        assert!(matches!(
            supervisor.take_supervisor_action().unwrap().0,
            Some(WorkerRuntimeSupervisorAction::Completed(
                SupervisorTestReaping {
                    restart_requested: false
                }
            ))
        ));
        supervisor.request_supervised_reset().unwrap();
        assert!(!consume_wake());
        assert_eq!(
            supervisor
                .start_supervised(2, ImmediateSupervisorStart)
                .unwrap(),
            Start::Started
        );
        assert!(consume_wake());
        supervisor.request_supervised_reset().unwrap();
        assert!(consume_wake());
        supervisor.request_supervised_reset().unwrap();
        assert!(!consume_wake());
    }

    #[test]
    fn start_after_stop_during_start_is_retained_for_restart() {
        use std::sync::{mpsc, Arc};
        let supervisor = Arc::new(super::WorkerRuntime::supervisor::<
            u32,
            (),
            SupervisorTestReaping,
        >(2, std::time::Duration::from_secs(1)));
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let worker_supervisor = Arc::clone(&supervisor);
        let worker = std::thread::spawn(move || {
            worker_supervisor.start_supervised(
                10,
                BlockingSupervisorStart {
                    started: started_tx,
                    release: release_rx,
                },
            )
        });
        started_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap();
        assert_eq!(
            supervisor.request_supervised_stop(10).unwrap(),
            super::WorkerRuntimeSupervisorStopDisposition::StartPending
        );
        assert_eq!(
            supervisor
                .start_supervised(10, ImmediateSupervisorStart)
                .unwrap(),
            super::WorkerRuntimeSupervisorStartDisposition::StartPending
        );
        release_tx.send(true).unwrap();
        assert_eq!(
            worker.join().unwrap().unwrap(),
            super::WorkerRuntimeSupervisorStartDisposition::ReapingPending
        );
        assert!(matches!(
            supervisor.take_supervisor_action().unwrap().0,
            Some(super::WorkerRuntimeSupervisorAction::Completed(
                SupervisorTestReaping {
                    restart_requested: true
                }
            ))
        ));
    }

    #[test]
    fn failed_start_after_stop_does_not_claim_reaper_ownership() {
        use std::sync::{mpsc, Arc};
        let supervisor = Arc::new(super::WorkerRuntime::supervisor::<
            u32,
            (),
            SupervisorTestReaping,
        >(2, std::time::Duration::from_secs(1)));
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let worker_supervisor = Arc::clone(&supervisor);
        let worker = std::thread::spawn(move || {
            worker_supervisor.start_supervised(
                11,
                BlockingSupervisorStart {
                    started: started_tx,
                    release: release_rx,
                },
            )
        });
        started_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap();
        assert_eq!(
            supervisor.request_supervised_stop(11).unwrap(),
            super::WorkerRuntimeSupervisorStopDisposition::StartPending
        );
        release_tx.send(false).unwrap();
        assert!(worker.join().unwrap().is_err());
        assert_eq!(
            supervisor.request_supervised_stop(11).unwrap(),
            super::WorkerRuntimeSupervisorStopDisposition::Complete
        );
        assert!(supervisor.take_supervisor_action().unwrap().0.is_none());
    }

    #[test]
    fn supervisor_stop_observation_is_nonblocking_and_retains_stop_transition() {
        use std::time::{Duration, Instant};
        let supervisor =
            WorkerRuntime::supervisor::<u32, (), SupervisorTestReaping>(1, Duration::from_secs(1));
        supervisor
            .start_supervised(1, ImmediateSupervisorStart)
            .unwrap();
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let supervisor = &supervisor;
            let holder = scope.spawn(move || {
                let _guard = supervisor.lock_supervisor_state().unwrap();
                locked_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_millis(200)).is_ok()
            });
            locked_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(supervisor.try_request_supervised_stop(1).unwrap(), None);
            assert!(!WorkerRuntime::wait_for_reaper_release(
                Instant::now() + Duration::from_millis(20),
                || {
                    Ok(supervisor.try_request_supervised_stop(1)?.map_or(
                        WorkerReaperRelease::Contended,
                        |disposition| {
                            if disposition == WorkerRuntimeSupervisorStopDisposition::Complete {
                                WorkerReaperRelease::Released(None)
                            } else {
                                WorkerReaperRelease::Pending
                            }
                        },
                    ))
                }
            )
            .unwrap());
            release_tx.send(()).ok();
            assert!(holder.join().unwrap());
        });
        assert_eq!(
            supervisor.try_request_supervised_stop(1).unwrap(),
            Some(WorkerRuntimeSupervisorStopDisposition::ReapingPending)
        );
        assert!(matches!(
            supervisor.take_supervisor_action().unwrap().0,
            Some(WorkerRuntimeSupervisorAction::Completed(_))
        ));
        assert_eq!(
            supervisor.try_request_supervised_stop(1).unwrap(),
            Some(WorkerRuntimeSupervisorStopDisposition::Complete)
        );
    }

    #[test]
    fn supervisor_state_poison_is_not_worker_slot_poison() {
        let supervisor =
            super::WorkerRuntime::supervisor::<u8, (), ()>(4, std::time::Duration::from_secs(1));
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = supervisor.lock_supervisor_state().unwrap();
            panic!("汚染を注入");
        }));
        for count in [1, 2] {
            assert!(matches!(supervisor.lock_supervisor_state(),
                Err(maleicacid_tuner_hal2_common::HalError::LockPoisoned(poison))
                if poison.lock == maleicacid_tuner_hal2_common::RuntimeLockKind::SupervisorState && poison.poison_count == count
            ));
        }
    }

    #[test]
    fn published_completion_is_joined_before_collection_reports_completed() {
        use super::{WorkerRuntime, WorkerRuntimePoll};
        use std::cell::RefCell;
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        struct TlsBlocker(mpsc::Sender<()>, mpsc::Receiver<()>);
        impl Drop for TlsBlocker {
            fn drop(&mut self) {
                if self.0.send(()).is_ok() {
                    let _ = self.1.recv();
                }
            }
        }
        thread_local! {
            static TLS_BLOCKER: RefCell<Option<TlsBlocker>> = const { RefCell::new(None) };
        }
        for wait_first in [false, true] {
            for fail in [false, true] {
                let (started_tx, started_rx) = mpsc::channel();
                let (release_tx, release_rx) = mpsc::channel();
                let mut owner =
                    WorkerRuntime::spawn_handle("tls-physical-join".into(), move || {
                        TLS_BLOCKER.with(|slot| {
                            *slot.borrow_mut() = Some(TlsBlocker(started_tx, release_rx))
                        });
                        if fail {
                            Err(23u32)
                        } else {
                            Ok(7u32)
                        }
                    })
                    .unwrap();
                started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
                assert!(owner.is_body_finished());
                // 本体終了と同時に自動観測を開始するがTLS中は物理完了ではない。
                assert!(matches!(
                    owner.join.state.lock().unwrap().state,
                    super::WorkerJoinState::Joining
                ));
                // 旧コードのjoinを試す負試験でもTLS破棄が永久に止まらないよう、
                // 独立threadへownerを移し、こちらがreleaseの権限を保つ。
                let (pending_tx, pending_rx) = mpsc::channel();
                let collector = std::thread::spawn(move || {
                    let deadline = Some(Instant::now() + Duration::from_millis(20));
                    let pending = if wait_first {
                        !owner.wait_until_finished(deadline).unwrap()
                            && matches!(owner.collect_if_finished(), WorkerRuntimePoll::Running)
                    } else {
                        matches!(owner.collect_if_finished(), WorkerRuntimePoll::Running)
                            && !owner.wait_until_finished(deadline).unwrap()
                    };
                    pending_tx
                        .send(pending && !owner.is_thread_finished_by(None).unwrap())
                        .unwrap();
                    assert!(owner
                        .wait_until_finished(Some(Instant::now() + Duration::from_secs(2)))
                        .unwrap());
                    let outcome = if fail { Err(23) } else { Ok(7) };
                    assert!(
                        matches!(owner.collect_if_finished(), WorkerRuntimePoll::Completed(actual) if actual == outcome)
                    );
                    assert!(matches!(
                        owner.collect_if_finished(),
                        WorkerRuntimePoll::OwnerFailure(
                            super::WorkerRuntimeOwnerFailure::ResultAlreadyCollected
                        )
                    ));
                });
                let pending = pending_rx.recv_timeout(Duration::from_millis(500));
                release_tx.send(()).unwrap();
                assert_eq!(pending, Ok(true));
                collector.join().unwrap();
            }
        }
    }

    #[test]
    fn native_join_publication_signals_registered_waiter() {
        use std::cell::RefCell;
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        struct TlsBlocker(mpsc::Sender<()>, mpsc::Receiver<()>);
        impl Drop for TlsBlocker {
            fn drop(&mut self) {
                self.0.send(()).unwrap();
                self.1.recv().unwrap();
            }
        }
        thread_local! {
            static TLS_BLOCKER: RefCell<Option<TlsBlocker>> = const { RefCell::new(None) };
        }
        for notify_first in [false, true] {
            let (entered_tx, entered_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            let mut owner = WorkerRuntime::spawn_handle("join通知".into(), move || {
                TLS_BLOCKER
                    .with(|slot| *slot.borrow_mut() = Some(TlsBlocker(entered_tx, release_rx)));
                Ok::<_, ()>(())
            })
            .unwrap();
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            if notify_first {
                release_tx.send(()).unwrap();
                // 実join結果が受信権取得より先行しても、通知は保留する。
                while !owner.is_thread_finished_by(None).unwrap() {
                    assert!(Instant::now() < deadline);
                    std::thread::yield_now();
                }
                let receiver = owner.join.try_notification_receiver().unwrap().unwrap();
                assert_eq!(
                    receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())),
                    Ok(())
                );
            } else {
                let receiver = owner.join.try_notification_receiver().unwrap().unwrap();
                assert_eq!(receiver.try_recv(), Err(mpsc::TryRecvError::Empty));
                release_tx.send(()).unwrap();
                // 受信権を保持しても実join発行側は通知を送れる。
                assert_eq!(
                    receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())),
                    Ok(())
                );
            }
            assert!(matches!(
                owner.collect_if_finished(),
                WorkerRuntimePoll::Completed(Ok(()))
            ));
        }
    }

    #[test]
    fn finite_join_wait_registers_before_poll_even_when_join_state_is_owned() {
        use super::WorkerRuntimeOwnerFailure;
        use std::cell::RefCell;
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        struct TlsBlocker(mpsc::Sender<()>, mpsc::Receiver<()>);
        impl Drop for TlsBlocker {
            fn drop(&mut self) {
                let _ = self.0.send(());
                let _ = self.1.recv();
            }
        }
        thread_local! {
            static TLS_BLOCKER: RefCell<Option<TlsBlocker>> = const { RefCell::new(None) };
        }
        for (contended, notification_contended, late, poison) in [
            (false, false, false, false),
            (true, false, false, false),
            (true, false, true, false),
            (false, true, false, false),
            (false, true, true, false),
            (false, false, false, true),
        ] {
            let (entered_tx, entered_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            let mut owner =
                WorkerRuntime::spawn_handle("期限付き実join通知".into(), move || {
                    TLS_BLOCKER
                        .with(|slot| *slot.borrow_mut() = Some(TlsBlocker(entered_tx, release_rx)));
                    Ok::<_, ()>(())
                })
                .unwrap();
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            if poison {
                let _ = std::panic::catch_unwind(|| {
                    let _guard = owner.join.notification_receiver.lock().unwrap();
                    panic!("通知先ロックを汚染");
                });
                assert_eq!(
                    owner.wait_until_finished(Some(Instant::now() + Duration::from_secs(1))),
                    Err(WorkerRuntimeOwnerFailure::CompletionLockPoison)
                );
                release_tx.send(()).unwrap();
            } else if notification_contended {
                // 通知先ロックの保持中もjoin結果を照会できる。発行側はjoin状態を先に解放する。
                let notification_guard = owner.join.notification_receiver.lock().unwrap();
                std::thread::scope(|scope| {
                    let (started_tx, started_rx) = mpsc::channel();
                    let (result_tx, result_rx) = mpsc::channel();
                    let handle = &owner;
                    let caller = scope.spawn(move || {
                        let deadline = Instant::now() + Duration::from_millis(100);
                        started_tx.send(()).unwrap();
                        result_tx
                            .send(handle.wait_until_finished(Some(deadline)))
                            .unwrap();
                    });
                    started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    if !late {
                        release_tx.send(()).unwrap();
                    }
                    let result = result_rx.recv_timeout(Duration::from_millis(200));
                    drop(notification_guard);
                    if late {
                        release_tx.send(()).unwrap();
                    }
                    caller.join().unwrap();
                    assert_eq!(result.unwrap(), Ok(!late));
                });
            } else {
                // 実waitを開始し、join状態の取得が不可能でも事前登録が成立することを確認する。
                let join_guard = contended.then(|| owner.join.state.lock().unwrap());
                std::thread::scope(|scope| {
                    let (started_tx, started_rx) = mpsc::channel();
                    let (result_tx, result_rx) = mpsc::channel();
                    let handle = &owner;
                    let caller = scope.spawn(move || {
                        let deadline = Instant::now() + Duration::from_millis(500);
                        started_tx.send(deadline).unwrap();
                        result_tx
                            .send(handle.wait_until_finished(Some(deadline)))
                            .unwrap();
                    });
                    let deadline = started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    let observed = loop {
                        if matches!(
                            owner.join.notification_receiver.try_lock(),
                            Err(std::sync::TryLockError::WouldBlock)
                        ) {
                            break true;
                        }
                        if Instant::now() >= deadline {
                            break false;
                        }
                        std::thread::yield_now();
                    };
                    // 実待機が通知を消費していることを、物理join未完のまま確認する。
                    // 受信権を取得するだけで待機通知を無視する対照は容量1の通知を消費できない。
                    let consumed = if observed && !late {
                        owner.join.notify();
                        loop {
                            match owner.join.notification_sender.try_send(()) {
                                Ok(()) => break true,
                                Err(mpsc::TrySendError::Full(())) => {
                                    if Instant::now() >= deadline {
                                        break false;
                                    }
                                    std::thread::yield_now();
                                }
                                Err(mpsc::TrySendError::Disconnected(())) => break false,
                            }
                        }
                    } else {
                        observed
                    };
                    drop(join_guard);
                    if late {
                        assert_eq!(
                            result_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                            Ok(false)
                        );
                        release_tx.send(()).unwrap();
                    } else {
                        release_tx.send(()).unwrap();
                        assert_eq!(
                            result_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                            Ok(true)
                        );
                    }
                    caller.join().unwrap();
                    assert!(
                        observed && consumed,
                        "実期限付き待機がjoin照会より先に通知を受信していません"
                    );
                });
            }
            // 期限超過・通知先汚染も同じ実物理回収値を後発受理できる。
            assert!(owner.wait_until_finished(None).unwrap());
            assert!(matches!(
                owner.collect_if_finished(),
                WorkerRuntimePoll::Completed(Ok(()))
            ));
        }
    }

    #[test]
    fn native_join_deadline_uses_completion_time_even_when_caller_resumes_late() {
        use std::sync::mpsc;
        use std::time::{Duration, Instant};
        for late in [false, true] {
            for fail in [false, true] {
                let (release_tx, release_rx) = mpsc::channel();
                let mut owner =
                    WorkerRuntime::spawn_handle("late-join-deadline".into(), move || {
                        release_rx.recv().unwrap();
                        if fail {
                            Err(23u32)
                        } else {
                            Ok(7u32)
                        }
                    })
                    .unwrap();
                let deadline = Instant::now() + Duration::from_millis(100);
                assert!(!owner.is_thread_finished_by(Some(deadline)).unwrap());
                if late {
                    std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
                }
                release_tx.send(()).unwrap();
                assert!(owner
                    .wait_until_finished(Some(Instant::now() + Duration::from_secs(2)))
                    .unwrap());
                std::thread::sleep(
                    deadline.saturating_duration_since(Instant::now()) + Duration::from_millis(5),
                );
                assert_eq!(owner.wait_until_finished(Some(deadline)), Ok(!late));
                assert_eq!(owner.is_thread_finished_by(Some(deadline)), Ok(!late));
                let expected = if fail { Err(23u32) } else { Ok(7u32) };
                if late {
                    assert!(matches!(
                        owner.collect_if_finished_by(Some(deadline)),
                        WorkerRuntimePoll::Running
                    ));
                    assert!(
                        matches!(owner.collect_if_finished(), WorkerRuntimePoll::Completed(result) if result == expected)
                    );
                } else {
                    assert!(
                        matches!(owner.collect_if_finished_by(Some(deadline)), WorkerRuntimePoll::Completed(result) if result == expected)
                    );
                }
            }
        }
    }

    #[test]
    fn native_join_pending_supervisor_reports_deadline_and_continues_reaping() {
        use super::{
            WorkerRuntime, WorkerRuntimeSupervisorAction, WorkerRuntimeSupervisorActiveEntry,
            WorkerRuntimeSupervisorReapingEntry, WorkerRuntimeSupervisorStartOperation,
        };
        use std::cell::RefCell;
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        struct TlsBlocker(mpsc::Sender<()>, mpsc::Receiver<()>);
        impl Drop for TlsBlocker {
            fn drop(&mut self) {
                if self.0.send(()).is_ok() {
                    let _ = self.1.recv();
                }
            }
        }
        thread_local! {
            static TLS_BLOCKER: RefCell<Option<TlsBlocker>> = const { RefCell::new(None) };
        }
        struct Active(WorkerRuntime<()>, Option<mpsc::Sender<()>>);
        impl WorkerRuntimeSupervisorActiveEntry for Active {
            fn supervisor_body_completion(&self) -> super::WorkerBodyCompletionObservation {
                let observation = self.0.observe_body_completion();
                if matches!(
                    observation,
                    super::WorkerBodyCompletionObservation::Contended(_)
                ) {
                    if let Some(probe) = &self.1 {
                        probe.send(()).unwrap();
                    }
                }
                observation
            }
            fn supervisor_request_stop(&self) {
                self.0.request_stop();
            }
        }
        struct Reaping {
            key: u32,
            active: Active,
            transferred_at: Instant,
            deadline_reported: bool,
            restart_requested: bool,
        }
        impl WorkerRuntimeSupervisorReapingEntry<u32, Active> for Reaping {
            type DeadlineTarget = u32;
            fn from_terminal(key: u32, active: Active) -> Self {
                Self {
                    key,
                    active,
                    transferred_at: Instant::now(),
                    deadline_reported: false,
                    restart_requested: false,
                }
            }
            fn from_stop(key: u32, active: Active) -> Self {
                Self::from_terminal(key, active)
            }
            fn from_reset(key: u32, active: Active) -> Self {
                Self::from_terminal(key, active)
            }
            fn supervisor_is_finished(
                &self,
                deadline: Option<Instant>,
            ) -> Result<bool, super::WorkerRuntimeOwnerFailure> {
                self.active.0.is_finished_by(deadline)
            }
            fn supervisor_set_restart_requested(&mut self, requested: bool) -> bool {
                std::mem::replace(&mut self.restart_requested, requested) != requested
            }
            fn supervisor_deadline_reported(&self) -> bool {
                self.deadline_reported
            }
            fn supervisor_mark_deadline_reported(&mut self) {
                self.deadline_reported = true;
            }
            fn supervisor_transferred_at(&self) -> Instant {
                self.transferred_at
            }
            fn supervisor_deadline_target(&self) -> Self::DeadlineTarget {
                self.key
            }
        }
        impl WorkerRuntimeSupervisorStartOperation<Active> for Active {
            fn start(self) -> Result<Active, maleicacid_tuner_hal2_common::HalError> {
                Ok(self)
            }
        }

        let supervisor =
            WorkerRuntime::supervisor::<u32, Active, Reaping>(2, Duration::from_millis(20));
        let (body_tx, body_rx) = mpsc::channel();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let worker = WorkerRuntime::spawn(
            "supervised-tls".into(),
            1,
            1,
            move |_| {
                TLS_BLOCKER
                    .with(|slot| *slot.borrow_mut() = Some(TlsBlocker(started_tx, release_rx)));
                Ok(())
            },
            move || {
                body_tx.send(()).unwrap();
            },
        )
        .unwrap();
        body_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        // wake通知は本体完了flagより後なので、active->reapingへの移管を見逃さない。
        assert!(worker.is_body_finished());
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        supervisor
            .start_supervised(1, Active(worker, None))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            let (action, next_wait) = supervisor.take_supervisor_action().unwrap();
            match action {
                Some(WorkerRuntimeSupervisorAction::Deadline(1)) => break,
                None => {
                    assert!(next_wait.is_some());
                    assert!(Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(2));
                }
                _ => panic!("TLS保留中に物理完了として扱われました"),
            }
        }
        let (action, next_wait) = supervisor.take_supervisor_action().unwrap();
        assert!(
            action.is_none() && next_wait.is_some(),
            "期限通知後も回収義務のみ再観測"
        );
        release_tx.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            let (action, next_wait) = supervisor.take_supervisor_action().unwrap();
            match action {
                Some(WorkerRuntimeSupervisorAction::Completed(job)) => {
                    assert_eq!(
                        job.active
                            .0
                            .join(|error| panic!("unexpected observer notice: {error:?}")),
                        super::WorkerTerminalResult::Normal(())
                    );
                    break;
                }
                None => {
                    assert!(next_wait.is_some());
                    assert!(Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(2));
                }
                _ => panic!("期限通知を二重に発行しました"),
            }
        }
        let (action, next_wait) = supervisor.take_supervisor_action().unwrap();
        assert!(
            action.is_none() && next_wait.is_none(),
            "回収義務がない監督はpollしない"
        );

        // 期限前後の実終了を、監督の次回実行が期限後でも区別する。
        for late in [false, true] {
            let supervisor =
                WorkerRuntime::supervisor::<u32, Active, Reaping>(2, Duration::from_millis(100));
            let (tls_tx, tls_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            let worker = WorkerRuntime::spawn(
                "supervised-delayed-tls".into(),
                1,
                1,
                move |_| {
                    TLS_BLOCKER
                        .with(|slot| *slot.borrow_mut() = Some(TlsBlocker(tls_tx, release_rx)));
                    Ok(())
                },
                || {},
            )
            .unwrap();
            tls_rx.recv_timeout(Duration::from_secs(1)).unwrap();
            supervisor
                .start_supervised(1, Active(worker, None))
                .unwrap();
            assert!(supervisor.take_supervisor_action().unwrap().0.is_none());
            let deadline = supervisor.lock_supervisor_state().unwrap().reaping[&1].transferred_at
                + Duration::from_millis(100);
            if late {
                std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
            }
            release_tx.send(()).unwrap();
            let observed = Instant::now() + Duration::from_secs(2);
            while !supervisor.lock_supervisor_state().unwrap().reaping[&1]
                .active
                .0
                .is_finished()
                .unwrap()
            {
                assert!(Instant::now() < observed);
                std::thread::yield_now();
            }
            std::thread::sleep(
                deadline.saturating_duration_since(Instant::now()) + Duration::from_millis(5),
            );
            let (action, _) = supervisor.take_supervisor_action().unwrap();
            let action = if late {
                assert!(matches!(
                    action,
                    Some(WorkerRuntimeSupervisorAction::Deadline(1))
                ));
                supervisor.take_supervisor_action().unwrap().0
            } else {
                action
            };
            let Some(WorkerRuntimeSupervisorAction::Completed(job)) = action else {
                panic!("期限通知後または期限内の物理回収結果が必要です");
            };
            assert_eq!(
                job.active.0.join(|error| panic!("回収監視失敗: {error:?}")),
                super::WorkerTerminalResult::Normal(())
            );
            assert!(supervisor.take_supervisor_action().unwrap().0.is_none());
        }

        // 無関係なactive本体完了ロックが保持されても、既に期限到達した別票を処理する。
        for poison in [false, true] {
            let budget = Duration::from_millis(20);
            let supervisor = WorkerRuntime::supervisor::<u32, Active, Reaping>(2, budget);
            let (first_tx, first_rx) = mpsc::channel();
            let first = WorkerRuntime::spawn(
                "期限到達票".into(),
                1,
                1,
                move |_| {
                    first_rx.recv().unwrap();
                    Ok(())
                },
                || {},
            )
            .unwrap();
            let (second_tx, second_rx) = mpsc::channel();
            let second = WorkerRuntime::spawn(
                "無関係なactive票".into(),
                2,
                1,
                move |_| {
                    second_rx.recv().unwrap();
                    Ok(())
                },
                || {},
            )
            .unwrap();
            let completion = second.handle.as_ref().unwrap().completion.clone();
            supervisor.start_supervised(1, Active(first, None)).unwrap();
            supervisor
                .start_supervised(2, Active(second, None))
                .unwrap();
            supervisor.request_supervised_stop(1).unwrap();
            std::thread::sleep(budget);
            std::thread::scope(|scope| {
                let (locked_tx, locked_rx) = mpsc::channel();
                let (returned_tx, returned_rx) = mpsc::channel();
                let completion = &completion;
                let holder = scope.spawn(move || {
                    let _guard = completion.0.lock().unwrap();
                    locked_tx.send(()).unwrap();
                    returned_rx.recv_timeout(Duration::from_millis(200)).is_ok()
                });
                locked_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                let action = supervisor.take_supervisor_action().unwrap().0;
                returned_tx.send(()).ok();
                assert!(holder.join().unwrap(), "無関係なactive票が監督を妨げました");
                assert!(matches!(
                    action,
                    Some(WorkerRuntimeSupervisorAction::Deadline(1))
                ));
            });
            assert!(supervisor
                .lock_supervisor_state()
                .unwrap()
                .active
                .contains_key(&2));
            if poison {
                let _ = std::panic::catch_unwind(|| {
                    let _guard = completion.0.lock().unwrap();
                    panic!("本体完了ロックを汚染");
                });
            }
            first_tx.send(()).unwrap();
            second_tx.send(()).unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            let mut completed = Vec::new();
            while completed.len() < 2 {
                match supervisor.take_supervisor_action().unwrap().0 {
                    Some(WorkerRuntimeSupervisorAction::Completed(job)) => {
                        let key = job.key;
                        let result = job.active.0.join(|error| panic!("回収監視失敗: {error:?}"));
                        if key == 2 && poison {
                            assert_eq!(
                                result,
                                super::WorkerRuntimeOwnerFailure::CompletionLockPoison
                                    .into_terminal_result("WorkerRuntime")
                            );
                        } else if key == 1 {
                            assert_eq!(result, super::WorkerTerminalResult::StopRequested);
                        } else {
                            assert_eq!(result, super::WorkerTerminalResult::Normal(()));
                        }
                        completed.push(key);
                    }
                    Some(WorkerRuntimeSupervisorAction::Deadline(2)) | None => {}
                    _ => panic!("期限通知の重複"),
                }
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            completed.sort();
            assert_eq!(completed, [1, 2]);
        }

        // 同一キーの再開始も、別キーの期限到来処理を止めずに現行状態を再照会する。
        // 本体稼働中、完了済み、汚染、待機中の停止/リセットを同じ実worker経路で対照する。
        struct NeverStart;
        impl WorkerRuntimeSupervisorStartOperation<Active> for NeverStart {
            fn start(self) -> Result<Active, maleicacid_tuner_hal2_common::HalError> {
                panic!("旧workerの回収前に新規起動しました");
            }
        }
        use super::WorkerRuntimeSupervisorStartDisposition as Start;
        for (finished, poison, cancel) in [
            (false, false, None),
            (true, false, None),
            (false, true, None),
            (false, false, Some(false)),
            (false, false, Some(true)),
        ] {
            let budget = Duration::from_millis(20);
            let supervisor = WorkerRuntime::supervisor::<u32, Active, Reaping>(2, budget);
            let (first_tx, first_rx) = mpsc::channel();
            let first = WorkerRuntime::spawn(
                "再開始時の別期限票".into(),
                1,
                1,
                move |_| {
                    first_rx.recv().unwrap();
                    Ok(())
                },
                || {},
            )
            .unwrap();
            let (second_tx, second_rx) = mpsc::channel();
            let (started_tx, started_rx) = mpsc::channel();
            let second = WorkerRuntime::spawn(
                "再開始照会対象".into(),
                2,
                1,
                move |_| {
                    if finished {
                        TLS_BLOCKER.with(|slot| {
                            *slot.borrow_mut() = Some(TlsBlocker(started_tx, second_rx))
                        });
                    } else {
                        started_tx.send(()).unwrap();
                        second_rx.recv().unwrap();
                    }
                    Ok(())
                },
                || {},
            )
            .unwrap();
            started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let completion = second.handle.as_ref().unwrap().completion.clone();
            let (probe_tx, probe_rx) = mpsc::channel();
            supervisor.start_supervised(1, Active(first, None)).unwrap();
            supervisor
                .start_supervised(2, Active(second, Some(probe_tx)))
                .unwrap();
            supervisor.request_supervised_stop(1).unwrap();
            std::thread::sleep(budget);
            let timely = std::sync::atomic::AtomicBool::new(false);
            let disposition = std::thread::scope(|scope| {
                let (held_tx, held_rx) = mpsc::channel();
                let (release_tx, release_rx) = mpsc::channel();
                let completion = &completion;
                let timely_ref = &timely;
                let holder = scope.spawn(move || {
                    let _guard = completion.0.lock().unwrap();
                    held_tx.send(()).unwrap();
                    timely_ref.store(
                        release_rx.recv_timeout(Duration::from_secs(2)).is_ok(),
                        std::sync::atomic::Ordering::Release,
                    );
                    if poison {
                        panic!("本体完了ロックを汚染");
                    }
                });
                held_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                let caller = scope.spawn(|| supervisor.start_supervised(2, NeverStart));
                // 再開始側が実際に同一キーの競合を観測してから別期限票を処理する。
                probe_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                assert!(matches!(
                    supervisor.take_supervisor_action().unwrap().0,
                    Some(WorkerRuntimeSupervisorAction::Deadline(1))
                ));
                if let Some(reset) = cancel {
                    if reset {
                        supervisor.request_supervised_reset().unwrap();
                    } else {
                        supervisor.request_supervised_stop(2).unwrap();
                    }
                }
                let released = release_tx.send(()).is_ok();
                assert_eq!(holder.join().is_err(), poison);
                assert!(
                    released && timely.load(std::sync::atomic::Ordering::Acquire),
                    "再開始が監督または停止処理を妨げました"
                );
                caller.join().unwrap().unwrap()
            });
            if finished || poison || cancel.is_some() {
                assert_eq!(disposition, Start::ReapingPending);
                assert!(supervisor.lock_supervisor_state().unwrap().reaping[&2].restart_requested);
                // 再開始を受理した後の停止/リセットは、その要求を取り消す。
                if cancel == Some(true) {
                    supervisor.request_supervised_reset().unwrap();
                } else {
                    supervisor.request_supervised_stop(2).unwrap();
                }
                assert!(!supervisor.lock_supervisor_state().unwrap().reaping[&2].restart_requested);
            } else {
                assert_eq!(disposition, Start::Active);
                assert!(supervisor
                    .lock_supervisor_state()
                    .unwrap()
                    .active
                    .contains_key(&2));
                supervisor.request_supervised_stop(2).unwrap();
            }
            first_tx.send(()).unwrap();
            second_tx.send(()).unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            let mut collected = Vec::new();
            while collected.len() < 2 {
                match supervisor.take_supervisor_action().unwrap().0 {
                    Some(WorkerRuntimeSupervisorAction::Completed(job)) => {
                        let result = job.active.0.join(|error| panic!("回収監視失敗: {error:?}"));
                        if job.key == 2 && poison {
                            assert_eq!(
                                result,
                                super::WorkerRuntimeOwnerFailure::CompletionLockPoison
                                    .into_terminal_result("WorkerRuntime")
                            );
                        }
                        collected.push(job.key);
                    }
                    Some(WorkerRuntimeSupervisorAction::Deadline(2)) | None => {}
                    _ => panic!("予期しない期限通知"),
                }
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            collected.sort();
            assert_eq!(collected, [1, 2]);
        }

        // 監督自身の完了ロックも投入側のworker保管ロック内で待たない。
        for poison in [false, true] {
            let supervisor = WorkerRuntime::supervisor::<u32, (), ()>(2, Duration::from_millis(20));
            let (running_tx, running_rx) = mpsc::channel();
            let (stop_tx, stop_rx) = mpsc::channel();
            supervisor
                .start_worker(
                    "監督の完了競合",
                    move |_| {
                        running_tx.send(()).unwrap();
                        stop_rx.recv().unwrap();
                        Ok(())
                    },
                    |_| {},
                )
                .unwrap();
            running_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let completion = {
                let slot = supervisor.worker.lock().unwrap();
                let super::SupervisorWorkerState::Running(worker) = &*slot else {
                    panic!("監督が未起動です");
                };
                worker.handle.as_ref().unwrap().completion.clone()
            };
            let timely = std::sync::atomic::AtomicBool::new(false);
            let result = std::thread::scope(|scope| {
                let (held_tx, held_rx) = mpsc::channel();
                let (release_tx, release_rx) = mpsc::channel();
                let completion = &completion;
                let timely_ref = &timely;
                let holder = scope.spawn(move || {
                    let _guard = completion.0.lock().unwrap();
                    held_tx.send(()).unwrap();
                    timely_ref.store(
                        release_rx.recv_timeout(Duration::from_secs(2)).is_ok(),
                        std::sync::atomic::Ordering::Release,
                    );
                    if poison {
                        panic!("監督の本体完了ロックを汚染");
                    }
                });
                held_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                let baseline = std::sync::Arc::strong_count(completion);
                let caller =
                    scope.spawn(|| supervisor.start_supervised(1, ImmediateSupervisorStart));
                let deadline = Instant::now() + Duration::from_secs(2);
                loop {
                    // 競合した投入側が完了ロックの読取り待機を取得したことを確認する。
                    if std::sync::Arc::strong_count(completion) > baseline {
                        break;
                    }
                    assert!(!caller.is_finished() && Instant::now() < deadline);
                    std::thread::yield_now();
                }
                assert!(supervisor.worker_terminal_result().unwrap().is_none());
                release_tx.send(()).unwrap();
                assert_eq!(holder.join().is_err(), poison);
                assert!(timely.load(std::sync::atomic::Ordering::Acquire));
                caller.join().unwrap()
            });
            if poison {
                assert_eq!(
                    result,
                    Err(super::WorkerRuntimeOwnerFailure::CompletionLockPoison
                        .into_hal("監督ワーカー"))
                );
                assert!(supervisor
                    .lock_supervisor_state()
                    .unwrap()
                    .active
                    .is_empty());
            } else {
                assert_eq!(result, Ok(Start::Started));
                supervisor.request_supervised_stop(1).unwrap();
            }
            stop_tx.send(()).unwrap();
        }

        // 監督thread自身がTLS破棄中の場合、物理terminalを捏造せず新規投入を拒否。
        let supervisor = WorkerRuntime::supervisor::<u32, (), ()>(2, Duration::from_millis(20));
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        supervisor
            .start_worker(
                "supervisor-tls",
                move |_| {
                    TLS_BLOCKER
                        .with(|slot| *slot.borrow_mut() = Some(TlsBlocker(started_tx, release_rx)));
                    Ok(())
                },
                |_| {},
            )
            .unwrap();
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(supervisor.worker_terminal_result().unwrap().is_none());
        assert!(supervisor
            .start_supervised(1, ImmediateSupervisorStart)
            .is_err());
        release_tx.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            if let Some(terminal) = supervisor.worker_terminal_result().unwrap() {
                assert_eq!(terminal, super::WorkerTerminalResult::Normal(()));
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn supervisor_observer_failure_does_not_starve_other_reaping_entries() {
        use super::{
            WorkerRuntimeOwnerFailure as Failure, WorkerRuntimeSupervisorAction as Action,
            WorkerRuntimeSupervisorReapingEntry, WorkerTerminalResult,
        };
        use std::time::{Duration, Instant};
        struct Entry {
            key: u32,
            worker: Option<WorkerRuntime<()>>,
            error: Option<Failure>,
            transferred_at: Instant,
            reported: bool,
        }
        impl WorkerRuntimeSupervisorReapingEntry<u32, ()> for Entry {
            type DeadlineTarget = u32;
            fn from_terminal(_: u32, _: ()) -> Self {
                panic!("試験は回収票を直接登録するためactive終端移管は発生しない")
            }
            fn from_stop(_: u32, _: ()) -> Self {
                panic!("試験は回収票を直接登録するためactive停止移管は発生しない")
            }
            fn from_reset(_: u32, _: ()) -> Self {
                panic!("試験は回収票を直接登録するためactiveリセット移管は発生しない")
            }
            fn supervisor_is_finished(&self, deadline: Option<Instant>) -> Result<bool, Failure> {
                if let Some(error) = self.error {
                    return Err(error);
                }
                match self.worker.as_ref() {
                    Some(worker) => worker.is_finished_by(deadline),
                    None => Ok(false),
                }
            }
            fn supervisor_set_restart_requested(&mut self, _: bool) -> bool {
                false
            }
            fn supervisor_deadline_reported(&self) -> bool {
                self.reported
            }
            fn supervisor_mark_deadline_reported(&mut self) {
                self.reported = true;
            }
            fn supervisor_transferred_at(&self) -> Instant {
                self.transferred_at
            }
            fn supervisor_deadline_target(&self) -> u32 {
                self.key
            }
        }
        let real_worker = || {
            let worker =
                WorkerRuntime::spawn("supervisor-fairness".into(), 1, 1, |_| Ok(()), || {})
                    .unwrap();
            assert!(worker
                .handle
                .as_ref()
                .unwrap()
                .wait_until_finished(Some(Instant::now() + Duration::from_secs(1)))
                .unwrap());
            worker
        };
        let budget = Duration::from_secs(10);
        let supervisor = WorkerRuntime::supervisor::<u32, (), Entry>(4, budget);
        let first_error = Failure::JoinObserverStartFailure { errno: Some(11) };
        let other_error = Failure::JoinObserverHandoffFailure;
        let now = Instant::now();
        {
            let mut state = supervisor.lock_supervisor_state().unwrap();
            for (key, worker, error, transferred_at) in [
                (1, Some(real_worker()), Some(first_error), now),
                (2, Some(real_worker()), None, now),
                (3, None, None, now - budget),
                (4, Some(real_worker()), Some(other_error), now),
            ] {
                state.reaping.insert(
                    key,
                    Entry {
                        key,
                        worker,
                        error,
                        transferred_at,
                        reported: false,
                    },
                );
            }
        }
        let (action, _) = supervisor.take_supervisor_action().unwrap();
        assert!(
            matches!(action, Some(Action::Deadline(3))),
            "後続票の期限は優先処理"
        );
        let (action, wait) = supervisor.take_supervisor_action().unwrap();
        assert!(
            matches!(action, Some(Action::PendingFailure { target: 4, error, deadline_reached: false }) if error == other_error)
        );
        assert!(wait.is_some());
        let (action, wait) = supervisor.take_supervisor_action().unwrap();
        assert!(
            matches!(action, Some(Action::PendingFailure { target: 1, error, deadline_reached: false }) if error == first_error)
        );
        assert!(wait.is_some());
        let (action, _) = supervisor.take_supervisor_action().unwrap();
        let Some(Action::Completed(entry)) = action else {
            panic!("先頭票の失敗は後続票の実回収を妨げない")
        };
        assert_eq!(entry.key, 2);
        assert_eq!(
            entry.worker.unwrap().join(|_| panic!("unexpected notice")),
            WorkerTerminalResult::Normal(())
        );
        let (action, _) = supervisor.take_supervisor_action().unwrap();
        assert!(matches!(
            action,
            Some(Action::PendingFailure { target: 4, .. })
        ));
        let (action, _) = supervisor.take_supervisor_action().unwrap();
        assert!(matches!(
            action,
            Some(Action::PendingFailure { target: 1, .. })
        ));
        supervisor
            .lock_supervisor_state()
            .unwrap()
            .reaping
            .get_mut(&1)
            .unwrap()
            .error = None;
        // エラーが解消すれば元の票・実join結果を消費できる。
        assert!(matches!(
            supervisor.take_supervisor_action().unwrap().0,
            Some(Action::PendingFailure { target: 4, .. })
        ));
        let Some(Action::Completed(entry)) = supervisor.take_supervisor_action().unwrap().0 else {
            panic!("元の回収義務が消失")
        };
        assert_eq!(entry.key, 1);
        assert_eq!(
            entry.worker.unwrap().join(|_| panic!("unexpected notice")),
            WorkerTerminalResult::Normal(())
        );
    }

    #[test]
    fn deferred_join_observer_reports_failure_after_registration_or_consumed_observation() {
        use super::{
            WorkerContext, WorkerHandle, WorkerJoin, WorkerRuntime,
            WorkerRuntimeOwnerFailure as Failure, WorkerTerminalResult,
        };
        use std::sync::mpsc;
        use std::time::Duration;
        let fail_with = |errno| {
            move |join: &super::SharedWorkerJoin, state: &mut WorkerJoin| {
                super::start_join_observer_with(join, state, |_| {
                    Err(std::io::Error::from_raw_os_error(errno))
                })
            }
        };
        let make_owner = || {
            let (release, body) = mpsc::channel();
            let (done, auto_attempt_done) = mpsc::channel();
            let owner = WorkerHandle::start_with_context_and_observer(
                "deferred-join-race".into(),
                move |_| {
                    body.recv_timeout(Duration::from_secs(2)).unwrap();
                    Ok::<_, ()>(WorkerTerminalResult::Normal(7))
                },
                WorkerContext::new(),
                move || {
                    done.send(()).unwrap();
                },
                move |join| super::start_join_observer_after_body_completion(join, fail_with(11)),
            )
            .unwrap();
            (owner, release, auto_attempt_done)
        };
        let e11 = Failure::JoinObserverStartFailure { errno: Some(11) };
        let e12 = Failure::JoinObserverStartFailure { errno: Some(12) };

        // callback登録時点では本体未完。初回の自動起動失敗も公開の型付き通知先へ渡る。
        let (owner, release, auto_attempt_done) = make_owner();
        let worker = WorkerRuntime {
            owner_id: 1,
            generation: 1,
            handle: Some(owner),
        };
        let (tx, rx) = mpsc::channel();
        worker.defer_terminal_result(move |result, prior| tx.send((result, prior)).unwrap());
        assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty));
        release.send(()).unwrap();
        auto_attempt_done
            .recv_timeout(Duration::from_secs(1))
            .unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            (Err(e11), None)
        );
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        // 自動起動の失敗を既に公開照会で受理した場合、次のDrop失敗だけを通知する。
        let (owner, release, auto_attempt_done) = make_owner();
        release.send(()).unwrap();
        auto_attempt_done
            .recv_timeout(Duration::from_secs(1))
            .unwrap();
        assert_eq!(owner.is_thread_finished_by(None), Err(e11));
        let (tx, rx) = mpsc::channel();
        owner.defer_result_with(
            move |result, prior| tx.send((result, prior)).unwrap(),
            || {},
            fail_with(12),
        );
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            (Err(e12), None)
        );
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn deferred_join_observer_rechecks_body_and_preserves_distinct_failures() {
        use super::{
            start_join_observer_after_body_completion, start_join_observer_with, SharedWorkerJoin,
            WorkerContext, WorkerHandle, WorkerJoin, WorkerRuntimeOwnerFailure as Failure,
            WorkerTerminalResult,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{mpsc, Arc};
        use std::time::Duration;

        let e11 = Failure::JoinObserverStartFailure { errno: Some(11) };
        let e12 = Failure::JoinObserverStartFailure { errno: Some(12) };
        let handoff = Failure::JoinObserverHandoffFailure;
        let attempt = |join: &SharedWorkerJoin,
                       state: &mut WorkerJoin,
                       error: Option<Failure>,
                       attempts: &AtomicUsize| {
            start_join_observer_with(join, state, |run| {
                attempts.fetch_add(1, Ordering::Relaxed);
                match error {
                    Some(Failure::JoinObserverStartFailure { errno: Some(errno) }) => {
                        Err(std::io::Error::from_raw_os_error(errno))
                    }
                    Some(Failure::JoinObserverHandoffFailure) => {
                        // 起動した監視threadに受信側が存在せず、元のhandleが残る。
                        drop(run);
                        Ok(std::thread::spawn(|| {}))
                    }
                    None => std::thread::Builder::new().spawn(run),
                    _ => panic!("試験入力範囲外"),
                }
            })
        };

        for auto_first in [false, true] {
            for (first, second) in [
                (Some(e11), None),
                (Some(e11), Some(e12)),
                (Some(e11), Some(e11)),
                (Some(e11), Some(handoff)),
                (Some(handoff), None),
                (Some(handoff), Some(e11)),
                (Some(handoff), Some(handoff)),
                (None, Some(e12)),
                (None, Some(handoff)),
                (None, None),
            ] {
                let (release, body) = mpsc::channel();
                let (body_ready, body_is_ready) = mpsc::channel();
                let (auto_go, auto_wait) = mpsc::channel();
                let (auto_done, auto_attempt_done) = mpsc::channel();
                let (finish, exit) = mpsc::channel();
                let (tx, rx) = mpsc::channel();
                let attempts = Arc::new(AtomicUsize::new(0));
                let auto_attempts = Arc::clone(&attempts);
                let (auto_error, drop_error) = if auto_first {
                    (first, second)
                } else {
                    (second, first)
                };
                let owner = WorkerHandle::start_with_context_and_observer(
                    "deferred-join-order".into(),
                    move |_| {
                        body.recv_timeout(Duration::from_secs(2)).unwrap();
                        Ok::<_, ()>(WorkerTerminalResult::Normal(7))
                    },
                    WorkerContext::new(),
                    move || {
                        auto_done.send(()).unwrap();
                        exit.recv_timeout(Duration::from_secs(2)).unwrap();
                    },
                    move |join| {
                        // 実workerの本体完了flag公開後、join lockを得る前に順序を固定する。
                        body_ready.send(()).unwrap();
                        auto_wait.recv_timeout(Duration::from_secs(2)).unwrap();
                        start_join_observer_after_body_completion(join, |join, state| {
                            attempt(join, state, auto_error, &auto_attempts)
                        });
                    },
                )
                .unwrap();
                assert!(!owner.is_body_finished());
                owner.defer_result_with(
                    move |result, prior| tx.send((result, prior)).unwrap(),
                    || {
                        // Dropがjoin lockへ入る直前に本体を終了させる。
                        release.send(()).unwrap();
                        body_is_ready.recv_timeout(Duration::from_secs(1)).unwrap();
                        if auto_first {
                            auto_go.send(()).unwrap();
                            auto_attempt_done
                                .recv_timeout(Duration::from_secs(1))
                                .unwrap();
                        }
                    },
                    |join, state| attempt(join, state, drop_error, &attempts),
                );
                let before_auto = if auto_first {
                    None
                } else {
                    // Drop先行失敗も通知先を消費せず、実workerが続けて結果を確定する。
                    let observed = (rx.try_recv(), attempts.load(Ordering::Relaxed));
                    auto_go.send(()).unwrap();
                    auto_attempt_done
                        .recv_timeout(Duration::from_secs(1))
                        .unwrap();
                    Some(observed)
                };
                let (expected, before_exit) = match (first, second) {
                    (Some(prior), Some(error)) => ((Err(error), Some(prior)), None),
                    (prior, _) => (
                        (Ok(Ok(WorkerTerminalResult::Normal(7))), prior),
                        Some(rx.try_recv()),
                    ),
                };
                finish.send(()).unwrap();
                if let Some(observed) = before_auto {
                    assert_eq!(observed, (Err(mpsc::TryRecvError::Empty), 1));
                }
                if let Some(observed) = before_exit {
                    assert_eq!(observed, Err(mpsc::TryRecvError::Empty));
                }
                assert_eq!(
                    attempts.load(Ordering::Relaxed),
                    if first.is_some() { 2 } else { 1 }
                );
                assert_eq!(
                    rx.recv_timeout(Duration::from_secs(1)).unwrap(),
                    expected,
                    "起動順={auto_first}, 初回={first:?}, 次回={second:?}"
                );
                assert_eq!(
                    rx.recv_timeout(Duration::from_secs(1)),
                    Err(mpsc::RecvTimeoutError::Disconnected)
                );
            }
        }
    }

    #[test]
    fn deferred_terminal_result_is_not_observation_failure_or_early_tls_completion() {
        use super::{WorkerRuntime, WorkerTerminalResult};
        use std::sync::mpsc;
        use std::time::Duration;
        struct TlsGate(mpsc::Sender<()>, mpsc::Receiver<()>);
        impl Drop for TlsGate {
            fn drop(&mut self) {
                self.0.send(()).unwrap();
                self.1.recv_timeout(Duration::from_secs(2)).unwrap();
            }
        }
        std::thread_local! {
            static GATE: std::cell::RefCell<Option<TlsGate>> = const { std::cell::RefCell::new(None) };
        }
        let (entered, tls) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let (tx, rx) = mpsc::channel();
        let worker = WorkerRuntime::spawn(
            "deferred-terminal-tls".into(),
            1,
            1,
            move |_| {
                GATE.with(|gate| *gate.borrow_mut() = Some(TlsGate(entered, wait)));
                Ok(7)
            },
            || {},
        )
        .unwrap();
        tls.recv_timeout(Duration::from_secs(1)).unwrap();
        worker.defer_terminal_result(move |terminal, prior| tx.send((terminal, prior)).unwrap());
        assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty));
        release.send(()).unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            (Ok(WorkerTerminalResult::Normal(7)), None)
        );
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn pending_join_observer_failure_is_reported_without_consuming_native_handle() {
        use super::{
            WorkerContext, WorkerHandle, WorkerJoin, WorkerJoinState,
            WorkerRuntimeOwnerFailure as Failure, WorkerRuntimePoll,
        };
        use std::sync::{Arc, Condvar, Mutex};
        use std::time::{Duration, Instant};
        for handoff in [false, true] {
            for path in 0..4 {
                let join = Arc::new(super::WorkerJoinShared::new(WorkerJoin {
                    state: WorkerJoinState::Ready(std::thread::spawn(|| {})),
                    auto_observer_attempted: true,
                    pending_failure: None,
                    deferred: None,
                }));
                let mut owner = WorkerHandle {
                    result: Arc::new(Mutex::new(Some(Ok::<_, ()>(7)))),
                    owner_failure: Arc::new(Mutex::new(None)),
                    completion: Arc::new((Mutex::new(true), Condvar::new())),
                    join,
                    collected: false,
                    context: WorkerContext::new(),
                };
                let error = if handoff {
                    Failure::JoinObserverHandoffFailure
                } else {
                    Failure::JoinObserverStartFailure { errno: Some(11) }
                };
                {
                    let mut state = owner.join.state.lock().unwrap();
                    let failure = super::start_join_observer_with(&owner.join, &mut state, |run| {
                        if handoff {
                            // 起動したthreadが受信側を失う対照。元のnative handleはまだ移管していない。
                            drop(run);
                            Ok(std::thread::spawn(|| {}))
                        } else {
                            Err(std::io::Error::from_raw_os_error(11))
                        }
                    });
                    assert_eq!(failure, Err(error));
                    assert!(matches!(state.state, WorkerJoinState::Ready(_)));
                }
                let deadline = Instant::now() + Duration::from_secs(1);
                match path {
                    0 => {
                        assert!(
                            matches!(owner.collect_if_finished(), WorkerRuntimePoll::PendingFailure(actual) if actual == error)
                        );
                        loop {
                            match owner.collect_if_finished() {
                                WorkerRuntimePoll::Running => assert!(Instant::now() < deadline),
                                WorkerRuntimePoll::Completed(Ok(7)) => break,
                                _ => panic!("回収結果の消失または失敗通知の重複"),
                            }
                            std::thread::yield_now();
                        }
                    }
                    1 => {
                        assert_eq!(owner.is_thread_finished_by(None), Err(error));
                        while !owner.is_thread_finished_by(None).unwrap() {
                            assert!(Instant::now() < deadline);
                            std::thread::yield_now();
                        }
                        assert_eq!(
                            owner.join_after_stop(|failure| panic!("重複通知 {failure:?}")),
                            Ok(Ok(7))
                        );
                    }
                    2 => {
                        assert_eq!(owner.wait_until_finished(Some(deadline)), Err(error));
                        assert!(owner.wait_until_finished(Some(deadline)).unwrap());
                        assert_eq!(
                            owner.join_after_stop(|failure| panic!("重複通知 {failure:?}")),
                            Ok(Ok(7))
                        );
                    }
                    3 => {
                        let mut actual = None;
                        assert_eq!(
                            owner.join_after_stop(|failure| actual = Some(failure)),
                            Ok(Ok(7))
                        );
                        assert_eq!(actual, Some(error));
                    }
                    // pathは直上の0..4からだけ取得するため、0〜3以外は到達不能。
                    _ => unreachable!(),
                }
            }
        }
    }

    #[test]
    fn owner_failure_conversion_preserves_typed_identity_and_terminal_category() {
        use super::{WorkerRuntimeOwnerFailure as Failure, WorkerTerminalResult};
        use maleicacid_tuner_hal2_common::{
            HalError, HalErrorDetail, HalInternalKind, WorkerLockKind,
        };
        for owner in ["frontend", "DVR notifier"] {
            for (failure, error, panic_or_join) in [
                (
                    Failure::ThreadPanic,
                    HalError::internal(
                        HalInternalKind::WorkerPanicOrJoinFailure,
                        format!("{owner}: thread panicked"),
                    ),
                    true,
                ),
                (
                    Failure::JoinFailure,
                    HalError::internal(
                        HalInternalKind::WorkerPanicOrJoinFailure,
                        format!("{owner}: thread join failed"),
                    ),
                    true,
                ),
                (
                    Failure::JoinObserverStartFailure { errno: Some(11) },
                    HalError::Io {
                        backend: owner,
                        operation: "物理join実行thread生成",
                        path: None,
                        errno: Some(11),
                        detail: HalErrorDetail::new("join observer could not start"),
                    },
                    false,
                ),
                (
                    Failure::JoinObserverStartFailure { errno: None },
                    HalError::Io {
                        backend: owner,
                        operation: "物理join実行thread生成",
                        path: None,
                        errno: None,
                        detail: HalErrorDetail::new("join observer could not start"),
                    },
                    false,
                ),
                (
                    Failure::JoinObserverHandoffFailure,
                    HalError::internal(
                        HalInternalKind::InvariantViolation,
                        format!("{owner}: physical join handoff failed"),
                    ),
                    false,
                ),
                (
                    Failure::ResultLockPoison,
                    HalError::WorkerLockPoisoned {
                        owner,
                        lock: WorkerLockKind::Result,
                    },
                    false,
                ),
                (
                    Failure::CompletionLockPoison,
                    HalError::WorkerLockPoisoned {
                        owner,
                        lock: WorkerLockKind::Completion,
                    },
                    false,
                ),
                (
                    Failure::MissingReport,
                    HalError::internal(
                        HalInternalKind::InvariantViolation,
                        format!("{owner}: finished without report"),
                    ),
                    false,
                ),
                (
                    Failure::ResultAlreadyCollected,
                    HalError::internal(
                        HalInternalKind::InvariantViolation,
                        format!("{owner}: thread result already collected"),
                    ),
                    false,
                ),
            ] {
                assert_eq!(failure.into_hal(owner), error);
                assert_eq!(
                    failure.into_terminal_result::<()>(owner),
                    if panic_or_join {
                        WorkerTerminalResult::PanicOrJoinFailure
                    } else {
                        WorkerTerminalResult::RuntimeFailure(error)
                    }
                );
            }
        }
    }

    #[test]
    fn supervisor_worker_uses_canonical_stop_and_terminal_collection() {
        use super::{WorkerRuntime, WorkerTerminalResult};
        use std::sync::{mpsc, Arc};
        use std::time::{Duration, Instant};
        let supervisor = Arc::new(WorkerRuntime::supervisor::<u32, (), ()>(
            1,
            Duration::from_secs(1),
        ));
        let (ready_tx, ready_rx) = mpsc::channel();
        let (terminal_tx, terminal_rx) = mpsc::channel();
        supervisor
            .start_worker(
                "supervisor-stop-test",
                move |control| {
                    ready_tx.send(()).unwrap();
                    while !control.stop_requested() {
                        control.wait_until(None);
                    }
                    Ok(())
                },
                move |terminal| terminal_tx.send(terminal.clone()).unwrap(),
            )
            .unwrap();
        ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(supervisor
            .start_worker("duplicate", |_| Ok(()), |_| {})
            .is_err());
        supervisor
            .worker_context
            .stop
            .store(true, std::sync::atomic::Ordering::Release);
        supervisor.worker_context.wake.notify();
        assert_eq!(
            terminal_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            WorkerTerminalResult::StopRequested
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(terminal) = supervisor.worker_terminal_result().unwrap() {
                assert_eq!(terminal, WorkerTerminalResult::StopRequested);
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert_eq!(
            supervisor.worker_terminal_result().unwrap(),
            Some(WorkerTerminalResult::StopRequested)
        );
    }

    #[test]
    fn dropping_supervisor_wakes_its_parked_worker_without_a_strong_cycle() {
        use super::WorkerRuntime;
        use std::sync::mpsc;
        use std::time::Duration;
        let supervisor = WorkerRuntime::supervisor::<u32, (), ()>(1, Duration::from_secs(1));
        let (ready_tx, ready_rx) = mpsc::channel();
        let (stopped_tx, stopped_rx) = mpsc::channel();
        supervisor
            .start_worker(
                "supervisor-drop-test",
                move |control| {
                    ready_tx.send(()).unwrap();
                    while !control.stop_requested() {
                        control.wait_until(None);
                    }
                    stopped_tx.send(()).unwrap();
                    Ok(())
                },
                |_| {},
            )
            .unwrap();
        ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        drop(supervisor);
        stopped_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn supervisor_preserves_panic_as_a_terminal_result() {
        use super::{WorkerRuntime, WorkerTerminalResult};
        use std::sync::mpsc;
        use std::time::{Duration, Instant};
        let supervisor = WorkerRuntime::supervisor::<u32, (), ()>(1, Duration::from_secs(1));
        let (terminal_tx, terminal_rx) = mpsc::channel();
        supervisor
            .start_worker(
                "supervisor-panic-test",
                |_| panic!("panicを注入"),
                move |terminal| terminal_tx.send(terminal.clone()).unwrap(),
            )
            .unwrap();
        assert_eq!(
            terminal_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            WorkerTerminalResult::PanicOrJoinFailure
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        while supervisor.worker_terminal_result().unwrap().is_none() {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert_eq!(
            supervisor.worker_terminal_result().unwrap(),
            Some(WorkerTerminalResult::PanicOrJoinFailure)
        );
    }

    #[test]
    fn reaper_presence_query_does_not_clone_values() {
        struct Value;
        impl Clone for Value {
            fn clone(&self) -> Self {
                panic!("存在確認で値を複製してはいけません");
            }
        }
        let pending = WorkerRuntimeReaperPending::new(1);
        let group = pending.reserve_group([(1, Value), (2, Value)]).unwrap();
        assert!(!pending.any_pending([]).unwrap());
        assert!(!pending.any_pending([&3, &4]).unwrap());
        assert!(pending.any_pending([&3, &2]).unwrap());
        assert!(pending.any_pending([&1, &1]).unwrap());
        pending.release_group(group).unwrap();
        assert!(!pending.any_pending([&1, &2]).unwrap());
    }

    #[test]
    fn reaper_handoff_uses_one_reserved_group() {
        let pending = super::WorkerRuntimeReaperPending::new(1);
        let group = pending.reserve_group([(1u32, 10u32)]).unwrap();
        let owner = pending.for_group(group);
        assert!(owner.attach_to_group(&1, 2, 20).unwrap());
        assert_eq!(pending.pending_value(&2).unwrap(), Some(20));
        assert!(!owner.attach_to_group(&1, 2, 21).unwrap());
        assert!(pending.reserve_group([(3, 30)]).is_err());
        pending.release_group(group).unwrap();
        assert_eq!(pending.pending_value(&1).unwrap(), None);
        assert_eq!(pending.pending_value(&2).unwrap(), None);
    }

    #[test]
    fn reaper_runner_view_cannot_modify_other_or_retired_group() {
        let pending = WorkerRuntimeReaperPending::new(2);
        let first = pending.reserve_group([(1u32, 10u32)]).unwrap();
        let old = pending.for_group(first);
        let second = pending.reserve_group([(2, 20)]).unwrap();
        let other = pending.for_group(second);
        assert!(other.update_value(&1, 10).is_err());
        assert!(other.attach_to_group(&1, 3, 30).is_err());
        pending.release_group(first).unwrap();
        let successor = pending.reserve_group([(1, 40)]).unwrap();
        let current = pending.for_group(successor);
        assert!(old.update_value(&1, 40).is_err());
        assert!(old.attach_to_group(&1, 3, 30).is_err());
        assert_eq!(pending.pending_value(&1).unwrap(), Some(40));
        assert_eq!(pending.pending_value(&3).unwrap(), None);
        assert!(current.attach_to_group(&1, 3, 30).unwrap());
        current.update_value(&3, 31).unwrap();
        assert_eq!(pending.pending_value(&3).unwrap(), Some(31));
        pending.release_group(successor).unwrap();
        pending.release_group(second).unwrap();
    }

    #[test]
    fn full_reaper_reservation_reports_busy_not_invariant_violation() {
        let pending = super::WorkerRuntimeReaperPending::new(1);
        let group = pending.reserve_group([(1u32, 1u32)]).unwrap();
        let error = pending.reserve_group([(2, 2)]).unwrap_err();
        assert!(matches!(
            error,
            maleicacid_tuner_hal2_common::HalError::Busy { .. }
        ));
        assert_eq!(pending.pending_value(&1).unwrap(), Some(1));
        pending.release_group(group).unwrap();
        assert!(pending.reserve_group([(2, 2)]).is_ok());
    }

    #[test]
    fn reaper_admission_timeout_keeps_both_endpoint_reservations() {
        use std::time::{Duration, Instant};
        let pending = super::WorkerRuntimeReaperPending::new(1);
        let group = pending.reserve_group([(1, 1), (2, 2)]).unwrap();
        for key in [1, 2] {
            let started = Instant::now();
            assert!(matches!(
                pending.wait_until_released(
                    [&key],
                    std::time::Instant::now() + Duration::from_millis(5)
                ),
                Err(maleicacid_tuner_hal2_common::HalError::CleanupFailed { .. })
            ));
            assert!(started.elapsed() < Duration::from_secs(1));
            assert_eq!(pending.pending_value(&key).unwrap(), Some(key));
            assert!(pending.reserve_group([(key, key)]).is_err());
        }
        pending.release_group(group).unwrap();
        assert!(pending
            .wait_until_released([&1, &2], std::time::Instant::now())
            .is_ok());
    }

    #[test]
    fn bounded_reservation_wait_does_not_wait_for_state_or_terminal_lock() {
        use std::sync::mpsc;
        use std::time::{Duration, Instant};
        for terminal_lock in [false, true] {
            for first_query in [false, true] {
                for zero_budget in [false, true] {
                    if zero_budget && !first_query {
                        continue;
                    }
                    let pending = WorkerRuntimeReaperPending::new(2);
                    let group = pending.reserve_group([(1u32, 1u32), (2, 2)]).unwrap();
                    let probe_group = if first_query {
                        None
                    } else {
                        Some(pending.reserve_group([(3, 3)]).unwrap())
                    };
                    let (locked_tx, locked_rx) = mpsc::channel();
                    let (release_tx, release_rx) = mpsc::channel();
                    std::thread::scope(|scope| {
                        let pending_ref = &pending;
                        let holder = scope.spawn(move || {
                            if let Some(probe_group) = probe_group {
                                let start = Instant::now();
                                while pending_ref
                                    .state
                                    .lock()
                                    .unwrap()
                                    .release_observers
                                    .is_empty()
                                {
                                    assert!(start.elapsed() < Duration::from_secs(2));
                                    std::thread::yield_now();
                                }
                                pending_ref.release_group(probe_group).unwrap();
                                // 別group解放の時刻が未完照会で消費されるまで待つ。
                                while pending_ref.state.lock().unwrap().release_observers[0]
                                    .released_at
                                    .is_some()
                                {
                                    assert!(start.elapsed() < Duration::from_secs(2));
                                    std::thread::yield_now();
                                }
                            }
                            if terminal_lock {
                                let _guard = pending_ref.failure.terminal_failure.lock().unwrap();
                                locked_tx.send(()).unwrap();
                                release_rx.recv_timeout(Duration::from_millis(200)).is_ok()
                            } else {
                                let _guard = pending_ref.state.lock().unwrap();
                                locked_tx.send(()).unwrap();
                                release_rx.recv_timeout(Duration::from_millis(200)).is_ok()
                            }
                        });
                        if first_query {
                            locked_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                        }
                        let budget = if zero_budget {
                            Duration::ZERO
                        } else {
                            Duration::from_millis(60)
                        };
                        let result =
                            pending.wait_until_released([&1, &2, &3], Instant::now() + budget);
                        // ロックを解放するのは呼出元の復帰後だけ。旧実装ではholder側が時間切れになる。
                        release_tx.send(()).ok();
                        assert!(holder.join().unwrap(), "期限付き待機がロックの解放を待った");
                        assert!(matches!(
                            result,
                            Err(maleicacid_tuner_hal2_common::HalError::CleanupFailed { .. })
                        ));
                    });
                    pending.release_group(group).unwrap();
                    assert!(pending
                        .wait_until_released([&1, &2], Instant::now())
                        .is_ok());
                }
            }
        }
    }

    #[test]
    fn expired_release_observers_do_not_accumulate_while_group_remains_pending() {
        use std::time::Instant;
        let pending = WorkerRuntimeReaperPending::new(1);
        let group = pending.reserve_group([(1, 1)]).unwrap();
        for _ in 0..24 {
            let wait = pending.begin_release_wait([&1]).unwrap();
            let held = pending.state.lock().unwrap();
            assert!(wait.wait(Instant::now()).is_err());
            assert!(held.release_observers.len() <= 1);
            assert!(held
                .release_observers
                .iter()
                .all(|observer| observer.active.strong_count() == 0));
        }
        pending.release_group(group).unwrap();
        assert!(pending.state.lock().unwrap().release_observers.is_empty());
        assert!(pending.wait_until_released([&1], Instant::now()).is_ok());
        assert!(pending.state.lock().unwrap().release_observers.is_empty());
    }

    #[test]
    fn contention_does_not_invalidate_earlier_release_receipt() {
        use std::time::{Duration, Instant};
        let old_receipt = Instant::now();
        let mut first = true;
        let deadline = Instant::now() + Duration::from_millis(7);
        let result = WorkerRuntime::wait_for_reaper_release(deadline, || {
            if first {
                first = false;
                Ok(WorkerReaperRelease::Contended)
            } else {
                Ok(WorkerReaperRelease::Released(Some(old_receipt)))
            }
        });
        assert_eq!(result, Ok(true));
    }

    #[test]
    fn bounded_reservation_wait_preserves_lock_poison_diagnostics() {
        use maleicacid_tuner_hal2_common::{HalError, RuntimeLockKind, WorkerLockKind};
        use std::time::Instant;
        for lock in [None, Some(RuntimeLockKind::WorkerReaperPending)] {
            let pending = WorkerRuntimeReaperPending::new(1);
            pending.reserve_group([(1u32, 1u32)]).unwrap();
            assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                match lock {
                    None => {
                        let _guard = pending.failure.terminal_failure.lock().unwrap();
                        panic!("終端ロックを汚染");
                    }
                    Some(_) => {
                        let _guard = pending.state.lock().unwrap();
                        panic!("予約ロックを汚染");
                    }
                }
            }))
            .is_err());
            for count in [1, 2] {
                let error = pending
                    .wait_until_released([&1], Instant::now())
                    .unwrap_err();
                if lock.is_none() {
                    assert_eq!(
                        error,
                        HalError::WorkerLockPoisoned {
                            owner: "ワーカー回収終端",
                            lock: WorkerLockKind::Result
                        }
                    );
                } else {
                    assert!(matches!(error, HalError::LockPoisoned(poison)
                        if Some(poison.lock) == lock && poison.poison_count == count));
                }
            }
        }
    }

    #[test]
    fn reaper_release_observation_does_not_extend_pending_deadline() {
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        let budget = Duration::from_millis(100);
        for first_query in [false, true] {
            for late in [false, true] {
                let pending = WorkerRuntimeReaperPending::new(1);
                let group = pending.reserve_group([(1, 1), (2, 2)]).unwrap();
                std::thread::scope(|scope| {
                    let (start_tx, start_rx) = mpsc::channel();
                    let (locked_tx, locked_rx) = mpsc::channel();
                    let (observe_tx, observe_rx) = mpsc::channel();
                    let pending = &pending;
                    let holder = scope.spawn(move || {
                        start_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                        let _guard = pending.lock_state().unwrap();
                        locked_tx.send(()).unwrap();
                        observe_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                        if late {
                            std::thread::sleep(budget);
                        }
                    });
                    if first_query {
                        start_tx.send(()).unwrap();
                        locked_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    }
                    let mut observed = first_query;
                    let deadline = Instant::now() + budget;
                    let result = WorkerRuntime::wait_for_reaper_release(deadline, || {
                        if observed {
                            observe_tx.send(()).unwrap();
                            pending.release_group(group)?;
                            Ok(WorkerReaperRelease::Released(Some(Instant::now())))
                        } else {
                            assert!(pending.any_pending([&1, &2])?);
                            start_tx.send(()).unwrap();
                            locked_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                            observed = true;
                            Ok(WorkerReaperRelease::Pending)
                        }
                    });
                    holder.join().unwrap();
                    assert_eq!(result, Ok(!late));
                });
                assert!(pending
                    .wait_until_released([&1, &2], Instant::now())
                    .is_ok());
                let next = pending.reserve_group([(1, 3), (2, 4)]).unwrap();
                pending.release_group(next).unwrap();
            }
        }
    }

    #[test]
    fn reaper_wait_accepts_receipt_at_deadline_not_observer_time() {
        use std::time::{Duration, Instant};
        // 最終poll区間(10 ms未満)の実予約解放を、期限後に再照会する。
        let pending = WorkerRuntimeReaperPending::new(1);
        let group = pending.reserve_group([(1, 1), (2, 2)]).unwrap();
        let mut receipt = None;
        let deadline = Instant::now() + Duration::from_millis(7);
        let mut first = true;
        let result = WorkerRuntime::wait_for_reaper_release(deadline, || {
            if first {
                first = false;
                assert!(pending.any_pending([&1, &2])?);
                // sleep前に解放し、確認関数の戻りをPendingのまま遅らせる。
                pending.release_group(group)?;
                receipt = Some(Instant::now());
                assert!(receipt.unwrap() <= deadline);
                Ok(WorkerReaperRelease::Pending)
            } else {
                std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
                assert!(Instant::now() >= deadline);
                Ok(WorkerReaperRelease::Released(receipt))
            }
        });
        assert_eq!(result, Ok(true));
        assert!(pending
            .wait_until_released([&1, &2], Instant::now())
            .is_ok());
    }

    #[test]
    fn reaper_wait_uses_actual_group_receipts_across_renewal() {
        use std::time::{Duration, Instant};

        for late in [false, true] {
            let pending = WorkerRuntimeReaperPending::new(2);
            let first = pending.reserve_group([(1, 1)]).unwrap();
            let second = pending.reserve_group([(2, 2)]).unwrap();

            let deadline = Instant::now() + Duration::from_millis(100);
            std::thread::scope(|scope| {
                let pending_ref = &pending;
                let release = scope.spawn(move || {
                    // 実waitが観測を登録してから再投入、解放を進める。
                    while pending_ref
                        .state
                        .lock()
                        .unwrap()
                        .release_observers
                        .is_empty()
                    {
                        assert!(Instant::now() < deadline);
                        std::thread::yield_now();
                    }
                    let renewed = pending_ref.renew_group_id(second).unwrap();
                    pending_ref.release_group(first).unwrap();
                    if late {
                        std::thread::sleep(
                            deadline.saturating_duration_since(Instant::now())
                                + Duration::from_millis(2),
                        );
                    }
                    pending_ref.release_group(renewed).unwrap();
                    Instant::now()
                });
                let result = pending.wait_until_released([&1, &2], deadline);
                let released_at = release.join().unwrap();
                assert_eq!(result.is_ok(), released_at <= deadline);
            });
            assert!(pending
                .wait_until_released([&1, &2], Instant::now())
                .is_ok());
        }
    }

    #[test]
    fn reservation_wait_handoff_preserves_actual_release_across_reuse() {
        use std::time::Instant;

        for late in [false, true] {
            let pending = WorkerRuntimeReaperPending::new(2);
            let first = pending.reserve_group([(1, 1)]).unwrap();
            let second = pending.reserve_group([(2, 2)]).unwrap();
            let wait = pending.begin_release_wait([&1, &2]).unwrap();
            assert!(!wait.is_released());
            let renamed = pending.renew_group_id(second).unwrap();
            pending.release_group(first).unwrap();
            let successor = pending.reserve_group([(1, 3)]).unwrap();
            pending.release_group(renamed).unwrap();
            let before = Instant::now() - std::time::Duration::from_nanos(1);
            pending.release_group(successor).unwrap();
            let deadline = if late { before } else { Instant::now() };
            // 期限後の照会でも初回保留確認に結び付いた最後の実解放時刻で判定する。
            assert_eq!(wait.wait(deadline).is_ok(), !late);
            assert!(pending.state.lock().unwrap().release_observers.is_empty());
            assert!(pending
                .wait_until_released([&1, &2], Instant::now())
                .is_ok());
        }
    }

    #[test]
    fn confirmed_reservation_wait_observes_release_in_final_poll_interval() {
        use std::sync::{mpsc, Arc, Mutex};
        use std::time::{Duration, Instant};

        struct ReleaseGateChannels {
            held: mpsc::Sender<()>,
            proceed: mpsc::Receiver<()>,
        }
        #[derive(Clone)]
        struct ReleaseGate(Arc<Mutex<Option<ReleaseGateChannels>>>);
        impl Drop for ReleaseGate {
            fn drop(&mut self) {
                if let Some(channels) = self.0.lock().unwrap().take() {
                    channels.held.send(()).unwrap();
                    channels
                        .proceed
                        .recv_timeout(Duration::from_secs(2))
                        .unwrap();
                }
            }
        }

        for late in [false, true] {
            let mut verified = false;
            for _ in 0..8 {
                let pending = WorkerRuntimeReaperPending::new(1);
                let (held_tx, held_rx) = mpsc::channel();
                let (proceed_tx, proceed_rx) = mpsc::channel();
                let group = pending
                    .reserve_group([(
                        1,
                        ReleaseGate(Arc::new(Mutex::new(Some(ReleaseGateChannels {
                            held: held_tx,
                            proceed: proceed_rx,
                        })))),
                    )])
                    .unwrap();
                let wait = pending.begin_release_wait([&1]).unwrap();
                assert_eq!(wait.initial, WorkerReaperRelease::Pending);
                let (result, released_at, deadline) = std::thread::scope(|scope| {
                    let pending_ref = &pending;
                    let release = scope.spawn(move || {
                        pending_ref.release_group(group).unwrap();
                        Instant::now()
                    });
                    held_rx.recv_timeout(Duration::from_secs(2)).unwrap();

                    let deadline = Instant::now() + Duration::from_millis(80);
                    let proceed = scope.spawn(move || {
                        let target = if late {
                            deadline + Duration::from_millis(10)
                        } else {
                            deadline - Duration::from_millis(8)
                        };
                        std::thread::sleep(target.saturating_duration_since(Instant::now()));
                        proceed_tx.send(()).unwrap();
                    });
                    let result = wait.wait(deadline);
                    proceed.join().unwrap();
                    let released_at = release.join().unwrap();
                    (result, released_at, deadline)
                });
                assert!(pending.wait_until_released([&1], Instant::now()).is_ok());
                assert!(pending
                    .state
                    .lock()
                    .unwrap()
                    .release_observers
                    .iter()
                    .all(|observer| observer.active.strong_count() == 0));
                if (released_at <= deadline) == late {
                    continue;
                }
                assert_eq!(result.is_ok(), !late);
                verified = true;
                break;
            }
            assert!(verified, "期限前後の解放条件を構成できませんでした");
        }
    }

    #[test]
    fn initially_contended_reservation_requires_an_in_deadline_observation() {
        use std::time::{Duration, Instant};

        for terminal in [false, true] {
            for late in [false, true] {
                let pending = WorkerRuntimeReaperPending::new(1);
                let group = pending.reserve_group([(1, 1)]).unwrap();
                let wait = if terminal {
                    let _held = pending.failure.terminal_failure.lock().unwrap();
                    pending.begin_release_wait([&1]).unwrap()
                } else {
                    let _held = pending.state.lock().unwrap();
                    pending.begin_release_wait([&1]).unwrap()
                };
                assert_eq!(wait.initial, WorkerReaperRelease::Contended);
                assert!(pending.state.lock().unwrap().release_observers.is_empty());
                pending.release_group(group).unwrap();
                let deadline = if late {
                    Instant::now() - Duration::from_millis(1)
                } else {
                    Instant::now() + Duration::from_secs(1)
                };
                assert_eq!(wait.wait(deadline).is_ok(), !late);
                assert!(pending.state.lock().unwrap().release_observers.is_empty());
            }
        }
    }

    #[test]
    fn reaper_release_observation_preserves_typed_failure() {
        use maleicacid_tuner_hal2_common::HalError;
        use std::time::{Duration, Instant};
        for budget in [Duration::from_millis(7), Duration::from_millis(100)] {
            let mut observed = false;
            let result = WorkerRuntime::wait_for_reaper_release(Instant::now() + budget, || {
                if observed {
                    return Err(HalError::WorkerReaperPanicked);
                }
                observed = true;
                Ok(WorkerReaperRelease::Pending)
            });
            assert_eq!(result, Err(HalError::WorkerReaperPanicked));
        }
    }

    #[test]
    fn continuing_reaper_reuses_reservation_and_releases_after_completion() {
        use std::sync::{mpsc, Arc};
        use std::time::Duration;

        let (first_tx, first_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        let (completed_tx, completed_rx) = mpsc::channel();
        let gate = Arc::new(std::sync::Mutex::new(resume_rx));
        let runner = Arc::new(
            move |attempt: u32,
                  _context: WorkerContext,
                  mut reservation: WorkerRuntimeReaperReservation<u32, u32>| {
                if attempt == 0 {
                    reservation.update_group_value(22)?;
                    first_tx.send(()).unwrap();
                    Ok(Some((1, reservation)))
                } else {
                    let result = gate.lock().unwrap().recv_timeout(Duration::from_secs(2));
                    completed_tx.send(result.is_ok()).unwrap();
                    reservation.release()?;
                    Ok(None)
                }
            },
        );
        let queue = WorkerRuntime::start_reaper_queue_with_reservation(
            1,
            "test-reaper-continuation",
            runner,
        )
        .unwrap();
        let reservation = queue.reserve_pending([(7, 7)]).unwrap();
        let update = queue.enqueue_with_reservation(0, reservation).unwrap();
        first_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(update.update(99).is_err());
        assert_eq!(queue.pending_value(&7).unwrap(), Some(22));
        resume_tx.send(()).unwrap();
        assert!(completed_rx.recv_timeout(Duration::from_secs(2)).unwrap());
        queue
            .wait_until_released([&7], std::time::Instant::now() + Duration::from_secs(2))
            .unwrap();
        assert_eq!(queue.pending_value(&7).unwrap(), None);
    }

    #[test]
    fn continuing_reaper_rejects_reservation_from_a_different_group() {
        use maleicacid_tuner_hal2_common::{HalError, HalInternalKind};
        use std::sync::{mpsc, Arc, Mutex};
        use std::time::Duration;

        for same_queue in [false, true] {
            let (foreign, _receiver) = reaper_queue_for_test(1);
            let alternate = Arc::new(Mutex::new(None));
            let alternate_for_runner = Arc::clone(&alternate);
            let (execution_tx, execution_rx) = mpsc::channel();
            let queue = WorkerRuntimeReaperQueue::start_owned(
                3,
                1,
                "test-reaper-continuation-owner",
                Arc::new(move |job: u32, _, _, reservation| {
                    execution_tx.send(job).unwrap();
                    drop(reservation);
                    Ok(alternate_for_runner
                        .lock()
                        .unwrap()
                        .take()
                        .map(|next| (1, next)))
                }),
            )
            .unwrap();
            let retained = queue.reserve_pending([(1u32, 11u32)]).unwrap();
            let other = if same_queue {
                queue.reserve_pending([(2, 22)]).unwrap()
            } else {
                foreign.reserve_pending([(2, 22)]).unwrap()
            };
            *alternate.lock().unwrap() = Some(other);
            queue.enqueue_reserved(0, [(3, 33)]).unwrap();
            assert_eq!(
                execution_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                0
            );
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            loop {
                match queue.check_health() {
                    Ok(()) if std::time::Instant::now() < deadline => std::thread::yield_now(),
                    Err(HalError::Internal {
                        kind: HalInternalKind::InvariantViolation,
                        ..
                    }) => break,
                    result => panic!("継続予約不一致の終端がありません: {result:?}"),
                }
            }
            assert!(execution_rx.try_recv().is_err());
            let state = queue.pending.state.lock().unwrap();
            assert_eq!(state.entries.get(&1), Some(&11));
            assert_eq!(state.entries.len(), 1);
            drop(state);
            if !same_queue {
                assert_eq!(foreign.pending_value(&2).unwrap(), None);
            }
            drop(retained);
        }
    }

    #[test]
    fn reaper_group_update_authority_is_bound_to_successful_submission() {
        use std::sync::{mpsc, Arc};
        use std::time::Duration;
        let (tx, rx) = mpsc::sync_channel(0);
        let queue = WorkerRuntime::start_reaper_queue_with_reservation(
            1,
            "test-reaper-submission-authority",
            Arc::new(move |_: (), _, reservation| {
                tx.send(reservation).unwrap();
                Ok(None)
            }),
        )
        .unwrap();
        for before_reenqueue in [false, true] {
            let reservation = queue.reserve_pending([(7u32, 11u32), (8, 11)]).unwrap();
            let stale = queue.enqueue_with_reservation((), reservation).unwrap();
            let mut returned = rx.recv_timeout(Duration::from_secs(2)).unwrap();
            returned.update_group_value(22).unwrap();
            let stale = if before_reenqueue {
                assert!(stale.update(99).is_err());
                assert_eq!(queue.pending_value(&7).unwrap(), Some(22));
                assert_eq!(queue.pending_value(&8).unwrap(), Some(22));
                None
            } else {
                Some(stale)
            };
            let update = queue.enqueue_with_reservation((), returned).unwrap();
            let returned = rx.recv_timeout(Duration::from_secs(2)).unwrap();
            if let Some(stale) = stale {
                assert!(stale.update(99).is_err());
            }
            assert_eq!(queue.pending_value(&7).unwrap(), Some(22));
            assert_eq!(queue.pending_value(&8).unwrap(), Some(22));
            update.update(33).unwrap();
            assert_eq!(queue.pending_value(&7).unwrap(), Some(33));
            assert_eq!(queue.pending_value(&8).unwrap(), Some(33));
            queue.release_reservation(returned).unwrap();
        }
        let reservation = queue.reserve_pending([(7, 11), (8, 11)]).unwrap();
        let stale = queue.enqueue_with_reservation((), reservation).unwrap();
        let returned = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let update = queue.enqueue_with_reservation((), returned).unwrap();
        let returned = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(stale.update(99).is_err());
        assert_eq!(queue.pending_value(&7).unwrap(), Some(11));
        assert_eq!(queue.pending_value(&8).unwrap(), Some(11));
        update.update(33).unwrap();
        assert_eq!(queue.pending_value(&7).unwrap(), Some(33));
        assert_eq!(queue.pending_value(&8).unwrap(), Some(33));
        queue.release_reservation(returned).unwrap();
        let next = queue.reserve_pending([(7, 44)]).unwrap();
        let retired = queue.enqueue_with_reservation((), next).unwrap();
        let returned = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        queue.release_reservation(returned).unwrap();
        let next = queue.reserve_pending([(7, 55)]).unwrap();
        assert!(retired.update(99).is_err());
        assert_eq!(queue.pending_value(&7).unwrap(), Some(55));
        assert_eq!(queue.pending_value(&8).unwrap(), None);
        queue.release_reservation(next).unwrap();
    }

    #[test]
    fn normal_reaper_invalidates_submission_update_after_owner_change() {
        use std::sync::{mpsc, Arc, Mutex};
        use std::time::Duration;
        #[derive(Clone, Copy)]
        enum OwnerChange {
            Update,
            Attach,
            DuplicateAttach,
            OtherGroupAttach,
            OwnOtherGroupAttach,
            None,
        }
        let (ready_tx, ready_rx) = mpsc::sync_channel(0);
        let (finish_tx, finish_rx) = mpsc::sync_channel(0);
        let finish_rx = Arc::new(Mutex::new(finish_rx));
        let queue = WorkerRuntime::start_reaper_queue(
            2,
            "test-normal-reaper-submission-update",
            Arc::new(move |change: OwnerChange, pending, _| {
                match change {
                    OwnerChange::Update => pending.update_value(&7, 22).unwrap(),
                    OwnerChange::Attach => assert!(pending.attach_to_group(&7, 9, 44).unwrap()),
                    OwnerChange::DuplicateAttach => {
                        assert!(!pending.attach_to_group(&7, 8, 44).unwrap())
                    }
                    OwnerChange::OtherGroupAttach => {
                        assert!(pending.attach_to_group(&10, 12, 55).is_err());
                        assert!(pending.update_value(&10, 44).is_err());
                    }
                    OwnerChange::OwnOtherGroupAttach => {
                        assert!(pending.attach_to_group(&10, 12, 55).unwrap());
                    }
                    OwnerChange::None => {}
                }
                ready_tx.send(()).unwrap();
                finish_rx.lock().unwrap().recv().unwrap();
            }),
        )
        .unwrap();
        for (change, before, after, accepted, added) in [
            (OwnerChange::Update, 22, [22, 11], false, None),
            (OwnerChange::Attach, 11, [11, 11], false, Some(44)),
            (OwnerChange::DuplicateAttach, 11, [33, 33], true, None),
            (OwnerChange::OtherGroupAttach, 11, [33, 33], true, None),
            (OwnerChange::None, 11, [33, 33], true, None),
        ] {
            let other = queue.reserve_pending([(10u32, 44u32)]).unwrap();
            let reservation = queue.reserve_pending([(7u32, 11u32), (8, 11)]).unwrap();
            let ticket = queue.enqueue_with_reservation(change, reservation).unwrap();
            ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(queue.pending_value(&7).unwrap(), Some(before));
            assert_eq!(queue.pending_value(&8).unwrap(), Some(11));
            assert_eq!(queue.pending_value(&9).unwrap(), added);
            assert_eq!(ticket.update(33).is_ok(), accepted);
            assert_eq!(queue.pending_value(&7).unwrap(), Some(after[0]));
            assert_eq!(queue.pending_value(&8).unwrap(), Some(after[1]));
            assert_eq!(queue.pending_value(&9).unwrap(), added);
            assert_eq!(queue.pending_value(&10).unwrap(), Some(44));
            assert_eq!(queue.pending_value(&12).unwrap(), None);
            finish_tx.send(()).unwrap();
            queue
                .wait_until_released([&7, &8], std::time::Instant::now() + Duration::from_secs(2))
                .unwrap();
            queue.release_reservation(other).unwrap();
        }

        // 別のrunner自身の追加は、先行groupの投入票に影響しない。
        let first = queue.reserve_pending([(7, 11), (8, 11)]).unwrap();
        let first_ticket = queue
            .enqueue_with_reservation(OwnerChange::None, first)
            .unwrap();
        ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let other = queue.reserve_pending([(10, 44)]).unwrap();
        let other_ticket = queue
            .enqueue_with_reservation(OwnerChange::OwnOtherGroupAttach, other)
            .unwrap();
        ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(first_ticket.update(33).is_ok());
        assert!(other_ticket.update(33).is_err());
        for (key, value) in [(7, 33), (8, 33), (10, 44), (12, 55)] {
            assert_eq!(queue.pending_value(&key).unwrap(), Some(value));
        }
        finish_tx.send(()).unwrap();
        finish_tx.send(()).unwrap();
        queue
            .wait_until_released(
                [&7, &8, &10, &12],
                std::time::Instant::now() + Duration::from_secs(2),
            )
            .unwrap();
    }

    #[test]
    fn reaper_returns_the_same_reservation_without_releasing_it() {
        use std::sync::{mpsc, Arc};
        use std::time::Duration;
        let (tx, rx) = mpsc::sync_channel(0);
        let queue = WorkerRuntime::start_reaper_queue_with_reservation(
            1,
            "test-reaper-reservation-handoff",
            Arc::new(move |_: (), _, reservation| {
                tx.send(reservation).unwrap();
                Ok(None)
            }),
        )
        .unwrap();
        queue.enqueue_reserved((), [(7u32, 11u32)]).unwrap();
        let reservation = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(queue.pending_value(&7).unwrap(), Some(11));
        assert!(queue.reserve_pending([(7, 12)]).is_err());
        queue.release_reservation(reservation).unwrap();
        assert_eq!(queue.pending_value(&7).unwrap(), None);
    }

    #[test]
    fn product_reaper_starts_exactly_two_lanes() {
        use std::sync::Arc;
        let queue = super::WorkerRuntime::start_reaper_queue(
            176,
            "test-product-reaper-lanes",
            Arc::new(
                |_: u32,
                 _: super::WorkerRuntimeReaperPending<u32, u32>,
                 _: super::WorkerContext| {},
            ),
        )
        .unwrap();
        assert_eq!(queue.lanes.len(), 2);
    }

    #[test]
    fn reaper_panic_ends_bounded_wait_early_without_releasing_obligations() {
        use maleicacid_tuner_hal2_common::HalError;
        use std::sync::{mpsc, Arc};
        use std::time::Duration;
        let queue = WorkerRuntime::start_reaper_queue(
            1,
            "test-reaper-panic",
            Arc::new(
                |_: u32, _: WorkerRuntimeReaperPending<u32, u32>, _: WorkerContext| {
                    panic!("回収中断を注入");
                },
            ),
        )
        .unwrap();
        queue.enqueue_reserved(1, [(1, 1)]).unwrap();
        let pending = queue.pending.clone();
        let (tx, rx) = mpsc::channel();
        let waiter = std::thread::spawn(move || {
            tx.send(
                pending
                    .wait_until_released([&1], std::time::Instant::now() + Duration::from_secs(30)),
            )
            .unwrap();
        });
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(3)).unwrap(),
            Err(HalError::WorkerReaperPanicked)
        );
        waiter.join().unwrap();
        assert_eq!(queue.check_health(), Err(HalError::WorkerReaperPanicked));
        assert_eq!(
            queue.pending.state.lock().unwrap().entries.get(&1),
            Some(&1)
        );
        assert!(matches!(
            queue.reserve_pending([(2, 2)]),
            Err(HalError::WorkerReaperPanicked)
        ));
    }

    #[test]
    fn observed_worker_reports_runtime_failure_and_panic_separately() {
        use maleicacid_tuner_hal2_common::HalError;
        use std::sync::mpsc;
        use std::time::Duration;
        for panic in [false, true] {
            let (tx, rx) = mpsc::channel();
            let (finish_tx, finish_rx) = mpsc::channel();
            let (observer_tx, observer_rx) = mpsc::channel();
            let error = HalError::cleanup_failed("試験", "失敗を注入");
            let injected = error.clone();
            let worker = WorkerRuntime::spawn_observed(
                "test-observed-terminal".into(),
                0,
                1,
                move |_| -> Result<(), HalError> {
                    finish_rx.recv_timeout(Duration::from_secs(3)).unwrap();
                    if panic {
                        panic!("異常終了を注入");
                    }
                    Err(injected)
                },
                move |terminal| {
                    tx.send(terminal.clone()).unwrap();
                    observer_rx.recv_timeout(Duration::from_secs(3)).unwrap();
                },
            )
            .unwrap();
            let expected = if panic {
                WorkerTerminalResult::PanicOrJoinFailure
            } else {
                WorkerTerminalResult::RuntimeFailure(error)
            };
            // 終端確定より前の受付は成功する。確定後はobserverの完了前でも拒否する。
            worker.wake().unwrap();
            finish_tx.send(()).unwrap();
            assert_eq!(rx.recv_timeout(Duration::from_secs(3)).unwrap(), expected);
            assert!(!worker.is_finished().unwrap());
            let rejected = worker.wake().is_err();
            observer_tx.send(()).unwrap();
            assert_eq!(
                worker.join(|error| panic!("unexpected observer notice: {error:?}")),
                expected
            );
            assert!(rejected);
        }
    }

    #[test]
    fn observed_worker_rejects_wake_after_terminal_commit() {
        use maleicacid_tuner_hal2_common::HalError;
        let worker = WorkerRuntime::spawn_observed(
            "test-finished-wake".into(),
            0,
            1,
            |_| Ok::<(), HalError>(()),
            |_| {},
        )
        .unwrap();
        worker
            .handle
            .as_ref()
            .unwrap()
            .wait_until_finished(None)
            .unwrap();
        assert!(matches!(worker.wake(), Err(HalError::CleanupFailed { .. })));
        assert_eq!(
            worker.join(|error| panic!("unexpected observer notice: {error:?}")),
            WorkerTerminalResult::Normal(())
        );
    }

    #[test]
    fn cleanup_reaper_waits_for_a_lane_without_starting_the_next_group() {
        use std::sync::{mpsc, Arc};
        use std::time::Duration;

        for lanes in [1, 2] {
            let (started_tx, started_rx) = mpsc::channel::<u32>();
            let runner = Arc::new(move |(key, resume): (u32, mpsc::Receiver<()>), _, _| {
                started_tx.send(key).unwrap();
                let _ = resume.recv_timeout(Duration::from_secs(3));
            });
            let queue =
                super::WorkerRuntimeReaperQueue::start(3, lanes, "test-reaper", runner).unwrap();
            let mut gates = Vec::new();
            for key in 0..=lanes as u32 {
                let (release, wait) = mpsc::channel();
                queue.enqueue_reserved((key, wait), [(key, key)]).unwrap();
                gates.push(release);
            }
            for _ in 0..lanes {
                assert_ne!(
                    started_rx.recv_timeout(Duration::from_secs(1)).unwrap(),
                    lanes as u32
                );
            }
            assert!(matches!(
                started_rx.try_recv(),
                Err(mpsc::TryRecvError::Empty)
            ));
            assert_eq!(
                queue.pending_value(&(lanes as u32)).unwrap(),
                Some(lanes as u32)
            );
            gates[0].send(()).unwrap();
            assert_eq!(
                started_rx.recv_timeout(Duration::from_secs(1)).unwrap(),
                lanes as u32
            );
            drop(gates);
        }
    }

    #[test]
    fn reaper_wait_is_cancelled_only_after_the_last_queue_owner_is_dropped() {
        use std::sync::{mpsc, Arc};
        use std::time::{Duration, Instant};
        let (started_tx, started_rx) = mpsc::channel();
        let (finished_tx, finished_rx) = mpsc::channel();
        let runner = Arc::new(
            move |(),
                  _pending: super::WorkerRuntimeReaperPending<u32, u32>,
                  context: super::WorkerContext| {
                started_tx.send(()).unwrap();
                context.wait_until(Instant::now().checked_add(Duration::from_secs(3_600)));
                finished_tx.send(context.stop_requested()).unwrap();
            },
        );
        let queue =
            super::WorkerRuntime::start_reaper_queue(1, "test-reaper-cancel", runner).unwrap();
        let remaining_owner = queue.clone();
        queue.enqueue_reserved((), [(1, 1)]).unwrap();
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        drop(queue);
        assert_eq!(finished_rx.try_recv(), Err(mpsc::TryRecvError::Empty));
        drop(remaining_owner);
        assert!(finished_rx.recv_timeout(Duration::from_secs(1)).unwrap());
    }

    #[test]
    fn wake_before_wait_is_retained_by_the_worker() {
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (continue_tx, continue_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let worker = super::WorkerRuntime::spawn(
            "wake-before-wait".into(),
            1,
            1,
            move |context| {
                ready_tx.send(()).unwrap();
                continue_rx.recv().unwrap();
                context.wait_until(Some(
                    std::time::Instant::now() + std::time::Duration::from_secs(10),
                ));
                done_tx.send(()).unwrap();
                Ok(())
            },
            || {},
        )
        .unwrap();
        ready_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap();
        worker.wake().unwrap();
        continue_tx.send(()).unwrap();
        done_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap();
        assert!(matches!(
            worker.join(|error| panic!("unexpected observer notice: {error:?}")),
            super::WorkerTerminalResult::Normal(())
        ));
    }

    #[test]
    fn stop_wakes_an_indefinitely_waiting_worker() {
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let worker = super::WorkerRuntime::spawn(
            "stop-parked".into(),
            2,
            1,
            move |context| {
                ready_tx.send(()).unwrap();
                while !context.stop_requested() {
                    context.wait_until(None);
                }
                done_tx.send(()).unwrap();
                Ok(())
            },
            || {},
        )
        .unwrap();
        ready_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap();
        worker.request_stop();
        done_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap();
        assert!(matches!(
            worker.join(|error| panic!("unexpected observer notice: {error:?}")),
            super::WorkerTerminalResult::StopRequested
        ));
    }
    use super::*;

    #[test]
    fn lost_cleanup_authority_keeps_the_obligation_reissuable() {
        for forget in [false, true] {
            let owner = WorkerRuntime::retain_cleanup(7);
            let first = owner.issue().unwrap();
            if forget {
                std::mem::forget(first);
            } else {
                drop(first);
            }
            assert!(owner.is_pending());
            let replacement = owner.issue().unwrap();
            assert!(matches!(
                replacement.execute(|value| WorkerCleanupProgress::Completed(*value)),
                Ok(WorkerCleanupRun::Completed(7))
            ));
            assert!(!owner.is_pending());
            assert!(owner.issue().is_err());
        }
    }

    #[test]
    fn superseded_cleanup_authority_cannot_execute_a_side_effect() {
        let owner = WorkerRuntime::retain_cleanup(0);
        let first = owner.issue().unwrap();
        let replacement = owner.issue().unwrap();
        assert!(matches!(
            first.execute::<()>(|_| panic!("失効した権限が実行されました")),
            Err(
                maleicacid_tuner_hal2_common::HalError::WorkerCleanupFailed {
                    kind: WorkerCleanupFailureKind::Superseded
                }
            )
        ));
        assert!(matches!(
            replacement.execute(|value| {
                *value += 1;
                WorkerCleanupProgress::Completed(*value)
            }),
            Ok(WorkerCleanupRun::Completed(1))
        ));
    }

    #[test]
    fn executing_cleanup_rejects_reissue_without_waiting() {
        let owner = WorkerRuntime::retain_cleanup(());
        let authority = owner.issue().unwrap();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            authority.execute(|_| {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                WorkerCleanupProgress::Completed(())
            })
        });
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap();
        assert!(owner.state.try_lock().is_ok());
        assert!(owner.issue().is_err());
        assert!(owner.is_pending());
        release_tx.send(()).unwrap();
        assert!(matches!(
            worker.join().unwrap(),
            Ok(WorkerCleanupRun::Completed(()))
        ));
        assert!(!owner.is_pending());
    }

    #[test]
    fn exhausted_cleanup_attempt_does_not_reuse_an_identity() {
        let owner = WorkerRuntime::retain_cleanup(());
        owner.state.lock().unwrap().attempt = u64::MAX;
        assert!(matches!(
            owner.issue(),
            Err(
                maleicacid_tuner_hal2_common::HalError::WorkerCleanupFailed {
                    kind: WorkerCleanupFailureKind::AttemptExhausted
                }
            )
        ));
        assert!(owner.is_pending());
    }

    #[test]
    fn interrupted_cleanup_keeps_the_obligation_and_rejects_blind_retry() {
        let owner = WorkerRuntime::retain_cleanup(0);
        let authority = owner.issue().unwrap();
        assert!(matches!(
            authority.execute::<()>(|value| {
                *value = 1;
                panic!("副作用の後で中断しました");
            }),
            Err(
                maleicacid_tuner_hal2_common::HalError::WorkerCleanupFailed {
                    kind: WorkerCleanupFailureKind::Interrupted,
                }
            )
        ));
        assert!(owner.is_pending());
        assert!(matches!(
            owner.issue(),
            Err(
                maleicacid_tuner_hal2_common::HalError::WorkerCleanupFailed {
                    kind: WorkerCleanupFailureKind::Quarantined
                }
            )
        ));
    }

    #[test]
    fn failed_cleanup_retains_its_result_and_rejects_retry() {
        let owner = WorkerRuntime::retain_cleanup(None);
        let authority = owner.issue().unwrap();
        assert!(matches!(
            authority.execute(|value| {
                *value = Some("停止失敗");
                WorkerCleanupProgress::Quarantined("停止失敗")
            }),
            Ok(WorkerCleanupRun::Completed("停止失敗"))
        ));
        assert!(owner.is_pending());
        assert!(matches!(
            &owner.state.lock().unwrap().phase,
            WorkerCleanupPhase::Quarantined(Some("停止失敗"))
        ));
        assert!(matches!(
            owner.issue(),
            Err(
                maleicacid_tuner_hal2_common::HalError::WorkerCleanupFailed {
                    kind: WorkerCleanupFailureKind::Quarantined,
                }
            )
        ));
    }

    #[test]
    fn ready_cleanup_metadata_contention_is_not_a_terminal_execution_failure() {
        use std::sync::{mpsc, Arc, Barrier};
        use std::time::Duration;
        #[derive(Clone, Copy)]
        enum Operation {
            Issue,
            Owns,
            Inspect,
            Execute,
        }
        for operation in [
            Operation::Issue,
            Operation::Owns,
            Operation::Inspect,
            Operation::Execute,
        ] {
            let owner = WorkerRuntime::retain_cleanup(7);
            let authority = owner.issue().unwrap();
            // Ready状態の短い照会用排他を保ったまま、既存の回収権限操作を開始する。
            let guard = owner.state.lock().unwrap();
            assert!(matches!(guard.phase, WorkerCleanupPhase::Ready(7)));
            let barrier = Arc::new(Barrier::new(2));
            let worker_barrier = barrier.clone();
            let (result_tx, result_rx) = mpsc::channel();
            std::thread::scope(|scope| {
                let owner_ref = &owner;
                let worker = scope.spawn(move || {
                    worker_barrier.wait();
                    let succeeded = match operation {
                        Operation::Issue => owner_ref.issue().is_ok(),
                        Operation::Owns => {
                            matches!(owner_ref.owns_current_authority(&authority), Ok(true))
                        }
                        Operation::Inspect => matches!(authority.inspect(|value| *value), Ok(7)),
                        Operation::Execute => matches!(
                            authority.execute(|value| WorkerCleanupProgress::Completed(*value)),
                            Ok(WorkerCleanupRun::Completed(7))
                        ),
                    };
                    result_tx.send(succeeded).unwrap();
                });
                barrier.wait();
                let before_release = result_rx.recv_timeout(Duration::from_millis(100));
                drop(guard);
                worker.join().unwrap();
                assert!(matches!(
                    before_release,
                    Err(mpsc::RecvTimeoutError::Timeout)
                ));
                assert!(result_rx.recv_timeout(Duration::from_secs(2)).unwrap());
            });
            assert_eq!(owner.is_pending(), !matches!(operation, Operation::Execute));
        }
    }

    #[test]
    fn cleanup_wait_releases_the_state_lock_and_keeps_the_attempt_exclusive() {
        let owner = WorkerRuntime::retain_cleanup(7);
        let authority = owner.issue().unwrap();
        let observed = authority
            .inspect(|value| {
                assert!(owner.state.try_lock().is_ok());
                assert!(matches!(
                    owner.issue(),
                    Err(
                        maleicacid_tuner_hal2_common::HalError::WorkerCleanupFailed {
                            kind: WorkerCleanupFailureKind::Executing,
                        }
                    )
                ));
                *value
            })
            .unwrap();
        assert_eq!(observed, 7);
        assert!(matches!(
            authority.execute(|value| WorkerCleanupProgress::Completed(*value)),
            Ok(WorkerCleanupRun::Completed(7))
        ));
    }

    fn reaper_queue_for_test(
        capacity: usize,
    ) -> (
        WorkerRuntimeReaperQueue<u32, u32, ()>,
        std::sync::mpsc::Receiver<WorkerRuntimeReaperQueuedJob<()>>,
    ) {
        let (sender, receiver) = std::sync::mpsc::channel::<WorkerRuntimeReaperQueuedJob<()>>();
        (
            WorkerRuntimeReaperQueue {
                lanes: std::sync::Arc::new(Vec::new()),
                sender: std::sync::Arc::new(sender),
                pending: WorkerRuntimeReaperPending::new(capacity.max(1)),
            },
            receiver,
        )
    }

    #[test]
    fn reaper_reservation_blocks_duplicates_until_explicit_release() {
        let (queue, _receiver) = reaper_queue_for_test(2);

        let reservation = queue.reserve_pending([(7, 11)]).unwrap();
        assert_eq!(queue.pending_value(&7).unwrap(), Some(11));
        assert!(queue.reserve_pending([(7, 12)]).is_err());

        queue.release_reservation(reservation).unwrap();
        assert_eq!(queue.pending_value(&7).unwrap(), None);
        assert!(queue.reserve_pending([(7, 13)]).is_ok());
    }

    #[test]
    fn unused_reaper_reservation_is_released_when_dropped() {
        let (queue, _receiver) = reaper_queue_for_test(1);
        {
            let reservation = queue.reserve_pending([(7, 70)]).unwrap();
            assert_eq!(queue.pending_value(&7).unwrap(), Some(70));
            drop(reservation);
        }
        assert_eq!(queue.pending_value(&7).unwrap(), None);
        assert!(queue.reserve_pending([(8, 80)]).is_ok());
    }

    #[test]
    fn dropped_reservation_retains_typed_release_failure() {
        use maleicacid_tuner_hal2_common::{HalError, HalInternalKind};

        let (queue, _receiver) = reaper_queue_for_test(1);
        let reservation = queue.reserve_pending([(7, 70)]).unwrap();
        queue.pending.release_group(reservation.group_id).unwrap();
        drop(reservation);
        assert!(matches!(
            queue.pending_value(&7),
            Err(HalError::ComposedFailure { primary, cleanup, .. })
                if matches!(*primary, HalError::WorkerReaperUnavailable)
                    && matches!(*cleanup, HalError::Internal { kind: HalInternalKind::InvariantViolation, .. })
        ));
    }

    #[test]
    fn reaper_rejects_duplicate_keys_in_one_group_without_side_effects() {
        let (queue, _receiver) = reaper_queue_for_test(2);
        let retained = queue.reserve_pending([(1, 10)]).unwrap();
        assert!(queue.reserve_pending([(2, 20), (2, 21)]).is_err());
        assert_eq!(queue.pending.pending_group_count().unwrap(), 1);
        assert_eq!(queue.pending_value(&1).unwrap(), Some(10));
        assert_eq!(queue.pending_value(&2).unwrap(), None);
        queue.release_reservation(retained).unwrap();
        assert!(queue.reserve_pending([(2, 22)]).is_ok());
    }

    #[test]
    fn reaper_channel_cannot_exceed_bounded_pending_groups() {
        let (queue, receiver) = reaper_queue_for_test(2);
        queue.enqueue_reserved((), [(1, 1)]).unwrap();
        queue.enqueue_reserved((), [(2, 2)]).unwrap();
        assert!(matches!(
            queue.enqueue_reserved((), [(3, 3)]),
            Err(maleicacid_tuner_hal2_common::HalError::Busy { .. })
        ));
        assert!(receiver.try_recv().is_ok());
        assert!(receiver.try_recv().is_ok());
        assert!(matches!(
            receiver.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        ));
        assert_eq!(queue.pending.pending_group_count().unwrap(), 2);
        let groups: Vec<_> = queue
            .pending
            .state
            .lock()
            .unwrap()
            .groups
            .keys()
            .copied()
            .collect();
        for id in groups {
            queue.pending.release_group(id).unwrap();
        }
    }

    #[test]
    fn reaper_capacity_counts_reservation_groups_not_keys() {
        let (queue, _receiver) = reaper_queue_for_test(1);

        let reservation = queue.reserve_pending([(1, 11), (2, 12)]).unwrap();
        assert_eq!(queue.pending.pending_group_count().unwrap(), 1);
        assert_eq!(queue.pending_value(&1).unwrap(), Some(11));
        assert_eq!(queue.pending_value(&2).unwrap(), Some(12));
        assert!(queue.reserve_pending([(3, 13)]).is_err());

        queue.release_reservation(reservation).unwrap();
        assert_eq!(queue.pending.pending_group_count().unwrap(), 0);
        assert!(queue.reserve_pending([(3, 13)]).is_ok());
    }

    #[test]
    fn cross_queue_release_releases_the_original_reservation_before_returning_error() {
        let (queue_a, _receiver_a) = reaper_queue_for_test(1);
        let (queue_b, _receiver_b) = reaper_queue_for_test(1);

        let reservation = queue_a.reserve_pending([(7, 11)]).unwrap();
        assert_eq!(queue_a.pending_value(&7).unwrap(), Some(11));
        assert!(queue_b.release_reservation(reservation).is_err());
        assert_eq!(queue_a.pending_value(&7).unwrap(), None);
        assert!(queue_a.reserve_pending([(7, 12)]).is_ok());
    }

    #[test]
    fn cross_queue_enqueue_releases_the_original_reservation_before_returning_error() {
        let (queue_a, _receiver_a) = reaper_queue_for_test(1);
        let (queue_b, _receiver_b) = reaper_queue_for_test(1);

        let reservation = queue_a.reserve_pending([(8, 21)]).unwrap();
        assert_eq!(queue_a.pending_value(&8).unwrap(), Some(21));
        assert!(queue_b.enqueue_with_reservation((), reservation).is_err());
        assert_eq!(queue_a.pending_value(&8).unwrap(), None);
        assert!(queue_a.reserve_pending([(8, 22)]).is_ok());
    }

    #[test]
    fn disconnected_reaper_send_releases_only_its_own_reservation_group() {
        let (queue, receiver) = reaper_queue_for_test(2);
        let retained = queue.reserve_pending([(1, 9)]).unwrap();
        drop(receiver);

        assert!(queue.enqueue_reserved((), [(2, 8)]).is_err());
        assert_eq!(queue.pending_value(&1).unwrap(), Some(9));
        assert_eq!(queue.pending_value(&2).unwrap(), None);
        assert_eq!(queue.pending.pending_group_count().unwrap(), 1);

        queue.release_reservation(retained).unwrap();
        assert_eq!(queue.pending.pending_group_count().unwrap(), 0);
    }

    #[test]
    fn reaper_health_check_preserves_reservation_on_runtime_failure() {
        let (queue, _receiver) = reaper_queue_for_test(1);
        let reservation = queue.reserve_pending([(7, 11)]).unwrap();
        assert_eq!(queue.check_health(), Ok(()));
        assert_eq!(queue.pending_value(&7).unwrap(), Some(11));
        let error = maleicacid_tuner_hal2_common::HalError::cleanup_failed(
            "回収器の試験",
            "runtime failureを注入",
        );
        queue
            .pending
            .failure
            .record_terminal(&WorkerTerminalResult::RuntimeFailure(error.clone()));
        assert_eq!(queue.check_health(), Err(error));
        assert_eq!(
            queue.pending.state.lock().unwrap().entries.get(&7),
            Some(&11)
        );
        drop(reservation);
        assert_eq!(
            queue.pending.state.lock().unwrap().entries.get(&7),
            Some(&11)
        );
    }

    #[test]
    fn reaper_pending_poison_preserves_identity_count_and_failed_state() {
        use maleicacid_tuner_hal2_common::{HalError, RuntimeLockKind};

        let (queue, _receiver) = reaper_queue_for_test(2);
        let pending = queue.pending.clone();
        let group = pending.reserve_group([(1, 9)]).unwrap();
        let clone = pending.clone();
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = pending.state.lock().unwrap();
            panic!("保留レジストリを汚染");
        }))
        .is_err());

        for (error, count) in [
            (pending.reserve_group([(2, 8)]).unwrap_err(), 1),
            (pending.release_group(group).unwrap_err(), 2),
            (clone.pending_value(&1).unwrap_err(), 3),
            (clone.update_value(&1, 7).unwrap_err(), 4),
            (clone.any_pending([&1, &1]).unwrap_err(), 5),
            (clone.any_pending([]).unwrap_err(), 6),
            (queue.check_health().unwrap_err(), 7),
        ] {
            assert!(matches!(
                error,
                HalError::LockPoisoned(poison)
                    if poison.lock == RuntimeLockKind::WorkerReaperPending
                        && poison.poison_count == count
                        && !poison.counter_saturated
            ));
        }
    }

    #[test]
    fn reaper_receiver_poison_is_visible_to_pending_callers_without_releasing_ownership() {
        use maleicacid_tuner_hal2_common::{HalError, RuntimeLockKind};

        let (queue, _receiver) = reaper_queue_for_test(2);
        let pending = queue.pending.clone();
        pending.reserve_group([(1, 9)]).unwrap();
        let clone = pending.clone();
        let (_sender, receiver) = std::sync::mpsc::channel::<()>();
        let receiver = PoisonTrackedMutex::new(receiver, RuntimeLockKind::WorkerReaperReceiver);
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = receiver.lock().unwrap();
            panic!("回収受信側を汚染");
        }))
        .is_err());

        let error = lock_reaper_receiver(&receiver, &pending.failure).unwrap_err();
        assert!(matches!(
            error,
            HalError::LockPoisoned(poison)
                if poison.lock == RuntimeLockKind::WorkerReaperReceiver
                    && poison.poison_count == 1
                    && !poison.counter_saturated
        ));
        assert_eq!(
            clone.pending_value(&1).unwrap_err(),
            HalError::WorkerReaperUnavailable
        );
        assert_eq!(
            clone.reserve_group([(2, 8)]).unwrap_err(),
            HalError::WorkerReaperUnavailable
        );
        assert_eq!(queue.check_health(), Err(HalError::WorkerReaperUnavailable));
        assert_eq!(pending.state.lock().unwrap().entries.get(&1), Some(&9));
    }

    #[test]
    fn supervisor_worker_poison_keeps_identity_and_detection_count() {
        use maleicacid_tuner_hal2_common::{HalError, RuntimeLockKind};

        let supervisor =
            WorkerRuntimeSupervisor::<i32, i32, i32>::new(1, std::time::Duration::from_millis(1));
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = supervisor.worker.lock().unwrap();
            panic!("監督ワーカーslotを汚染");
        }))
        .is_err());

        for count in [1, 2] {
            let error = supervisor.worker_terminal_result().unwrap_err();
            assert!(matches!(
                error,
                HalError::LockPoisoned(poison)
                    if poison.lock == RuntimeLockKind::SupervisorWorker
                        && poison.poison_count == count
                        && !poison.counter_saturated
            ));
        }
    }

    #[test]
    fn unfinished_worker_thread_query_does_not_wait_for_join_lock() {
        use std::sync::mpsc;
        use std::time::Duration;

        let (release_tx, release_rx) = mpsc::channel();
        let worker = WorkerRuntime::spawn(
            "unfinished-worker-query".into(),
            1,
            1,
            move |_| {
                release_rx.recv().unwrap();
                Ok(())
            },
            || {},
        )
        .unwrap();
        let handle = worker.handle.as_ref().unwrap();
        let result = std::thread::scope(|scope| {
            let guard = handle.join.state.lock().unwrap();
            let (tx, rx) = mpsc::channel();
            let query = scope.spawn(move || tx.send(handle.is_thread_finished_by(None)).unwrap());
            let result = rx.recv_timeout(Duration::from_millis(100));
            drop(guard);
            query.join().unwrap();
            result
        });
        release_tx.send(()).unwrap();
        assert_eq!(
            worker.join(|error| panic!("回収監視失敗: {error:?}")),
            WorkerTerminalResult::Normal(())
        );
        assert_eq!(result, Ok(Ok(false)));
    }

    #[test]
    fn physical_join_poll_and_bounded_wait_do_not_wait_for_owned_locks() {
        use std::sync::mpsc;
        use std::time::{Duration, Instant};
        for completion_lock in [false, true] {
            for zero_budget in [false, true] {
                let mut owner =
                    WorkerRuntime::spawn_handle("期限付きjoin照会".into(), || Ok::<_, ()>(()))
                        .unwrap();
                assert!(owner
                    .wait_until_finished(Some(Instant::now() + Duration::from_secs(2)))
                    .unwrap());
                let completion = owner.completion.clone();
                let join = owner.join.clone();
                std::thread::scope(|scope| {
                    let (locked_tx, locked_rx) = mpsc::channel();
                    let (release_tx, release_rx) = mpsc::channel();
                    let holder = scope.spawn(move || {
                        if completion_lock {
                            let _guard = completion.0.lock().unwrap();
                            locked_tx.send(()).unwrap();
                            release_rx.recv_timeout(Duration::from_millis(200)).is_ok()
                        } else {
                            let _guard = join.state.lock().unwrap();
                            locked_tx.send(()).unwrap();
                            release_rx.recv_timeout(Duration::from_millis(200)).is_ok()
                        }
                    });
                    locked_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    let budget = if zero_budget {
                        Duration::ZERO
                    } else {
                        Duration::from_millis(20)
                    };
                    assert!(!owner
                        .wait_until_finished(Some(Instant::now() + budget))
                        .unwrap());
                    assert!(!owner.is_thread_finished_by(None).unwrap());
                    assert!(matches!(
                        owner.collect_if_finished(),
                        WorkerRuntimePoll::Running
                    ));
                    release_tx.send(()).ok();
                    assert!(holder.join().unwrap());
                });
                assert!(matches!(
                    owner.collect_if_finished(),
                    WorkerRuntimePoll::Completed(Ok(()))
                ));
            }
        }
    }

    #[test]
    fn join_preserves_result_and_completion_poison_identity() {
        use maleicacid_tuner_hal2_common::{HalError, WorkerLockKind};

        for lock in [WorkerLockKind::Result, WorkerLockKind::Completion] {
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            let worker = WorkerRuntime::spawn(
                "poisoned-owner".into(),
                3,
                1,
                move |_| {
                    release_rx.recv().unwrap();
                    Ok(())
                },
                || {},
            )
            .unwrap();
            let handle = worker.handle.as_ref().unwrap();
            let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match lock {
                WorkerLockKind::Result => {
                    let _guard = handle.result.lock().unwrap();
                    panic!("結果ロックを汚染");
                }
                WorkerLockKind::Completion => {
                    let _guard = handle.completion.0.lock().unwrap();
                    panic!("完了ロックを汚染");
                }
            }));
            assert!(poisoned.is_err());
            release_tx.send(()).unwrap();
            assert_eq!(
                worker.join(|error| panic!("unexpected observer notice: {error:?}")),
                WorkerTerminalResult::RuntimeFailure(HalError::WorkerLockPoisoned {
                    owner: "WorkerRuntime",
                    lock,
                })
            );
        }
    }

    #[test]
    fn dropping_handle_wakes_worker_without_a_fallible_cleanup() {
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let worker = WorkerRuntime::spawn(
            "drop-stop".into(),
            4,
            1,
            move |context| {
                ready_tx.send(()).unwrap();
                while !context.stop_requested() {
                    context.wait_until(None);
                }
                done_tx.send(()).unwrap();
                Ok(())
            },
            || {},
        )
        .unwrap();
        ready_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap();
        drop(worker);
        done_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap();
    }

    #[test]
    fn worker_failure_domain_maps_to_runtime_failure_kind() {
        assert_eq!(
            WorkerFailureDomain::Signal.runtime_failure_kind(),
            WorkerRuntimeFailureKind::SignalPoisoned
        );
        assert_eq!(
            WorkerFailureDomain::Backend.runtime_failure_kind(),
            WorkerRuntimeFailureKind::BackendFailed
        );
    }

    #[test]
    fn fmq_wake_failure_preserves_committed_payload_for_retry() {
        let result =
            FmqDeliveryTxn::new(FmqObjectKind::Filter)
                .commit_payload(188, Ok(188), || Err(FmqFailureKind::EventFlagWakeFailed));
        assert_eq!(result.action, FmqDeliveryAction::WakePending);
        assert_eq!(result.bytes, 188);
    }

    #[test]
    fn fmq_write_failure_or_short_write_never_wakes_any_queue() {
        use std::cell::Cell;
        for kind in [
            FmqObjectKind::Filter,
            FmqObjectKind::DvrPlayback,
            FmqObjectKind::DvrRecord,
        ] {
            let wake_calls = Cell::new(0u32);
            let write_failed = FmqDeliveryTxn::new(kind).commit_payload(
                188,
                Err(FmqFailureKind::WriteFailed),
                || {
                    wake_calls.set(wake_calls.get() + 1);
                    Ok(())
                },
            );
            assert_eq!(
                write_failed.action,
                FmqDeliveryAction::RuntimeFailed(FmqFailureKind::WriteFailed)
            );
            let short_write = FmqDeliveryTxn::new(kind).commit_payload(188, Ok(187), || {
                wake_calls.set(wake_calls.get() + 1);
                Ok(())
            });
            assert_eq!(
                short_write.action,
                FmqDeliveryAction::RuntimeFailed(FmqFailureKind::ShortWrite)
            );
            assert_eq!(wake_calls.get(), 0, "write不成立で通知してはならない");
            let committed = FmqDeliveryTxn::new(kind).commit_payload(188, Ok(188), || {
                wake_calls.set(wake_calls.get() + 1);
                Ok(())
            });
            assert_eq!(committed.action, FmqDeliveryAction::Continue);
            assert_eq!(wake_calls.get(), 1);
        }
    }

    #[test]
    fn fmq_short_write_fails_before_wake_commit() {
        let result =
            FmqDeliveryTxn::new(FmqObjectKind::Filter).commit_payload(188, Ok(187), || Ok(()));
        assert_eq!(result.phase, FmqDeliveryPhase::Write);
        assert_eq!(
            result.action,
            FmqDeliveryAction::RuntimeFailed(FmqFailureKind::ShortWrite)
        );
    }
}
