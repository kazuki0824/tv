use std::sync::Arc;

use maleicacid_tuner_hal2_common::HalError;
use maleicacid_tuner_hal2_domain_request::{AidlObjectGeneration, AidlObjectId, AidlObjectKind};

use crate::object_close_txn::CloseCleanupAttemptKey;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObjectDomainCleanupKind {
    Frontend,
    FrontendQuarantine,
    Lnb,
    LnbDropLeakRecord,
}

impl ObjectDomainCleanupKind {
    pub(crate) fn close_for_object_kind(object_kind: AidlObjectKind) -> Option<Self> {
        match object_kind {
            AidlObjectKind::Frontend => Some(Self::Frontend),
            AidlObjectKind::Lnb => Some(Self::Lnb),
            AidlObjectKind::Tuner
            | AidlObjectKind::Demux
            | AidlObjectKind::Filter
            | AidlObjectKind::Dvr
            | AidlObjectKind::Descrambler => None,
        }
    }

    pub(crate) fn drop_leak_for_object_kind(object_kind: AidlObjectKind) -> Option<Self> {
        match object_kind {
            AidlObjectKind::Frontend => Some(Self::FrontendQuarantine),
            AidlObjectKind::Lnb => Some(Self::LnbDropLeakRecord),
            AidlObjectKind::Tuner
            | AidlObjectKind::Demux
            | AidlObjectKind::Filter
            | AidlObjectKind::Dvr
            | AidlObjectKind::Descrambler => None,
        }
    }
}

/// 既存object tableの寿命をcleanup票へ引き継ぐ。
#[derive(Clone, Debug)]
pub(crate) struct ObjectDomainCleanupIdentity(Arc<()>);

impl ObjectDomainCleanupIdentity {
    pub(crate) fn new() -> Self {
        Self(Arc::new(()))
    }
}

impl PartialEq for ObjectDomainCleanupIdentity {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for ObjectDomainCleanupIdentity {}

#[must_use]
#[derive(Debug, Eq, PartialEq)]
pub struct ObjectDomainCleanupCommand {
    owner: ObjectDomainCleanupIdentity,
    object_kind: AidlObjectKind,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
    cleanup_kind: ObjectDomainCleanupKind,
    close_attempt: Option<(AidlObjectId, AidlObjectGeneration, CloseCleanupAttemptKey)>,
}

#[cfg(test)]
static_assertions::assert_not_impl_any!(ObjectDomainCleanupCommand: Clone, Copy);

impl ObjectDomainCleanupCommand {
    pub(crate) fn new(
        table: &crate::object_table::RuntimeObjectTable,
        object_kind: AidlObjectKind,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        cleanup_kind: ObjectDomainCleanupKind,
    ) -> Self {
        Self {
            owner: table.domain_cleanup_identity().clone(),
            object_kind,
            object_id,
            generation,
            cleanup_kind,
            close_attempt: None,
        }
    }

    pub(crate) fn for_close(
        table: &crate::object_table::RuntimeObjectTable,
        object_kind: AidlObjectKind,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        cleanup_kind: ObjectDomainCleanupKind,
        close_attempt: (AidlObjectId, AidlObjectGeneration, CloseCleanupAttemptKey),
    ) -> Self {
        let mut command = Self::new(table, object_kind, object_id, generation, cleanup_kind);
        command.close_attempt = Some(close_attempt);
        command
    }

    pub(crate) fn is_current_close_attempt(
        &self,
        table: &crate::object_table::RuntimeObjectTable,
    ) -> bool {
        self.is_issued_by(table)
            && self.close_attempt.is_some_and(|(id, generation, attempt)| {
                table.close_cleanup_attempt_is_current(id, generation, attempt)
            })
    }

    pub(crate) fn is_issued_by(&self, table: &crate::object_table::RuntimeObjectTable) -> bool {
        &self.owner == table.domain_cleanup_identity()
    }

    pub fn object_kind(&self) -> AidlObjectKind {
        self.object_kind
    }

    pub fn object_id(&self) -> AidlObjectId {
        self.object_id
    }

    pub fn generation(&self) -> AidlObjectGeneration {
        self.generation
    }

    pub fn cleanup_kind(&self) -> ObjectDomainCleanupKind {
        self.cleanup_kind
    }

    pub(crate) fn execute_with<E>(self, executor: &mut E) -> ObjectDomainCleanupOutcome
    where
        E: ObjectDomainCleanupExecutor,
    {
        let object_kind = self.object_kind;
        let object_id = self.object_id;
        let generation = self.generation;
        let cleanup_kind = self.cleanup_kind;
        let result = match cleanup_kind {
            ObjectDomainCleanupKind::Frontend | ObjectDomainCleanupKind::FrontendQuarantine => {
                executor.execute_frontend_cleanup(self)
            }
            ObjectDomainCleanupKind::Lnb => executor.execute_lnb_cleanup(self),
            ObjectDomainCleanupKind::LnbDropLeakRecord => {
                executor.execute_lnb_drop_leak_record(self)
            }
        };
        ObjectDomainCleanupOutcome::completed(
            object_kind,
            object_id,
            generation,
            cleanup_kind,
            result,
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObjectDomainCleanupOutcome {
    object_kind: AidlObjectKind,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
    cleanup_kind: ObjectDomainCleanupKind,
    result: Result<(), HalError>,
}

impl ObjectDomainCleanupOutcome {
    pub(crate) fn completed(
        object_kind: AidlObjectKind,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        cleanup_kind: ObjectDomainCleanupKind,
        result: Result<(), HalError>,
    ) -> Self {
        Self {
            object_kind,
            object_id,
            generation,
            cleanup_kind,
            result,
        }
    }

    pub fn object_kind(&self) -> AidlObjectKind {
        self.object_kind
    }

    pub fn object_id(&self) -> AidlObjectId {
        self.object_id
    }

    pub fn generation(&self) -> AidlObjectGeneration {
        self.generation
    }

    pub fn cleanup_kind(&self) -> ObjectDomainCleanupKind {
        self.cleanup_kind
    }

    pub(crate) fn result(&self) -> Result<(), HalError> {
        self.result.clone()
    }
}

pub trait ObjectDomainCleanupExecutor {
    fn execute_frontend_cleanup(
        &mut self,
        command: ObjectDomainCleanupCommand,
    ) -> Result<(), HalError>;

    fn execute_lnb_cleanup(&mut self, command: ObjectDomainCleanupCommand) -> Result<(), HalError>;

    fn execute_lnb_drop_leak_record(
        &mut self,
        command: ObjectDomainCleanupCommand,
    ) -> Result<(), HalError>;
}
