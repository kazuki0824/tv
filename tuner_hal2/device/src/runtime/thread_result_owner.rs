//! 正規control-core worker result ownerに対するdevice-domain adapter。

use std::time::Instant;

use maleicacid_tuner_hal2_common::{HalError, HalErrorDetail};
use maleicacid_tuner_hal2_control_core::{
    WorkerContext, WorkerHandle, WorkerRuntime, WorkerRuntimePoll, WorkerTerminalResult,
};

pub(crate) enum ThreadResultPoll<T> {
    Running,
    PendingFailure(HalError),
    Completed(Result<T, HalError>),
}

#[derive(Debug)]
pub(crate) enum ThreadResultWaitFailure {
    Pending(HalError),
    Terminal(HalError),
}

pub(crate) struct ThreadResultOwner<T> {
    owner: WorkerHandle<T, HalError>,
    name: &'static str,
}

impl<T> core::fmt::Debug for ThreadResultOwner<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ThreadResultOwner")
            .field("name", &self.name)
            .finish()
    }
}

impl<T> ThreadResultOwner<T>
where
    T: Send + 'static,
{
    pub(crate) fn start(
        name: &'static str,
        run: impl FnOnce() -> Result<T, HalError> + Send + 'static,
    ) -> Result<Self, HalError> {
        Self::start_controlled(name, move |_| run())
    }

    pub(crate) fn start_controlled(
        name: &'static str,
        run: impl FnOnce(WorkerContext) -> Result<T, HalError> + Send + 'static,
    ) -> Result<Self, HalError> {
        let owner =
            WorkerRuntime::spawn_controlled_handle(name.to_owned(), run).map_err(|error| {
                HalError::Io {
                    backend: name,
                    operation: "スレッド生成",
                    path: None,
                    errno: error.raw_os_error(),
                    detail: HalErrorDetail::new(error.to_string()),
                }
            })?;
        Ok(Self { owner, name })
    }

    pub(crate) fn is_body_finished(&self) -> bool {
        self.owner.is_body_finished()
    }

    pub(crate) fn request_stop(&self) {
        self.owner.request_stop()
    }

    pub(crate) fn wake(&self) {
        self.owner.wake()
    }

    pub(crate) fn collect_if_finished(&mut self) -> ThreadResultPoll<T> {
        self.collect_if_finished_by(None)
    }

    pub(crate) fn collect_if_finished_by(
        &mut self,
        deadline: Option<Instant>,
    ) -> ThreadResultPoll<T> {
        match self.owner.collect_if_finished_by(deadline) {
            WorkerRuntimePoll::Running => ThreadResultPoll::Running,
            WorkerRuntimePoll::PendingFailure(error) => {
                ThreadResultPoll::PendingFailure(error.into_hal(self.name))
            }
            WorkerRuntimePoll::Completed(result) => ThreadResultPoll::Completed(result),
            WorkerRuntimePoll::OwnerFailure(error) => {
                ThreadResultPoll::Completed(Err(error.into_hal(self.name)))
            }
        }
    }

    pub(crate) fn collect_terminal_if_finished(
        &mut self,
        deadline: Option<Instant>,
    ) -> Result<Option<WorkerTerminalResult<T>>, HalError> {
        match self.owner.collect_if_finished_by(deadline) {
            WorkerRuntimePoll::Running => Ok(None),
            WorkerRuntimePoll::PendingFailure(error) => Err(error.into_hal(self.name)),
            WorkerRuntimePoll::Completed(Ok(result)) => {
                Ok(Some(WorkerTerminalResult::Normal(result)))
            }
            WorkerRuntimePoll::Completed(Err(error)) => {
                Ok(Some(WorkerTerminalResult::RuntimeFailure(error)))
            }
            WorkerRuntimePoll::OwnerFailure(error) => {
                Ok(Some(error.into_terminal_result(self.name)))
            }
        }
    }

    pub(crate) fn join_terminal_after_stop(
        self,
        notice: impl FnOnce(HalError),
    ) -> WorkerTerminalResult<T> {
        let name = self.name;
        match self
            .owner
            .join_after_stop(|error| notice(error.into_hal(name)))
        {
            Ok(Ok(result)) => WorkerTerminalResult::Normal(result),
            Ok(Err(error)) => WorkerTerminalResult::RuntimeFailure(error),
            Err(error) => error.into_terminal_result(name),
        }
    }

    pub(crate) fn join_after_stop(self, notice: impl FnOnce(HalError)) -> Result<T, HalError> {
        let name = self.name;
        match self
            .owner
            .join_after_stop(|error| notice(error.into_hal(name)))
        {
            Ok(result) => result,
            Err(error) => Err(error.into_hal(name)),
        }
    }

    pub(crate) fn wait_until_finished(
        &self,
        deadline: Option<Instant>,
    ) -> Result<bool, ThreadResultWaitFailure> {
        self.owner.wait_until_finished(deadline).map_err(|error| {
            let failure = error.into_hal(self.name);
            if error.is_pending_observer_failure() {
                ThreadResultWaitFailure::Pending(failure)
            } else {
                ThreadResultWaitFailure::Terminal(failure)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn adapter_reports_normal_completion() {
        let owner = ThreadResultOwner::start("normal", || Ok(7u32)).unwrap();
        assert_eq!(
            owner
                .join_after_stop(|error| panic!("unexpected pending observer failure: {error:?}"))
                .unwrap(),
            7
        );
    }

    #[test]
    fn collected_result_does_not_become_a_panic() {
        use maleicacid_tuner_hal2_common::HalInternalKind;
        let mut owner = ThreadResultOwner::start("collected", || Ok(7u32)).unwrap();
        assert!(owner.wait_until_finished(None).unwrap());
        assert_eq!(
            owner.collect_terminal_if_finished(None),
            Ok(Some(WorkerTerminalResult::Normal(7)))
        );
        assert_eq!(
            owner.join_terminal_after_stop(|error| panic!("予期しない監視失敗: {error:?}")),
            WorkerTerminalResult::RuntimeFailure(HalError::internal(
                HalInternalKind::InvariantViolation,
                "collected: thread result already collected",
            ))
        );
    }

    #[test]
    fn panic_keeps_its_terminal_category() {
        use maleicacid_tuner_hal2_common::HalInternalKind;
        let direct = ThreadResultOwner::<()>::start("panic", || panic!("injected")).unwrap();
        assert_eq!(
            direct.join_after_stop(|error| panic!("予期しない監視失敗: {error:?}")),
            Err(HalError::internal(
                HalInternalKind::WorkerPanicOrJoinFailure,
                "panic: thread panicked"
            ))
        );
        let owner = ThreadResultOwner::<()>::start("panic", || panic!("injected")).unwrap();
        assert_eq!(
            owner.join_terminal_after_stop(|error| panic!(
                "unexpected pending observer failure: {error:?}"
            )),
            WorkerTerminalResult::PanicOrJoinFailure
        );
    }

    #[test]
    fn adapter_reports_running_then_completion() {
        let (resume_tx, resume_rx) = std::sync::mpsc::channel();
        let mut owner = ThreadResultOwner::start("running", move || {
            resume_rx.recv().unwrap();
            Ok(())
        })
        .unwrap();
        assert!(matches!(
            owner.collect_if_finished(),
            ThreadResultPoll::Running
        ));
        resume_tx.send(()).unwrap();
        assert!(owner
            .wait_until_finished(Some(Instant::now() + Duration::from_secs(1)))
            .unwrap());
        assert!(matches!(
            owner.collect_if_finished(),
            ThreadResultPoll::Completed(Ok(()))
        ));
    }
}
