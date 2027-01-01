use std::sync::Arc;

use maleicacid_tuner_hal2_common::HalError;
use maleicacid_tuner_hal2_domain_request::AidlObjectKind;

pub use crate::object_close_txn::ObjectDomainCleanupCommand;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObjectDomainCleanupKind {
    Frontend,
    FrontendQuarantine,
    Lnb,
    LnbDropLeakRecord,
}

impl ObjectDomainCleanupKind {
    pub(crate) fn for_object_kind(
        object_kind: AidlObjectKind,
        close_attempt: bool,
    ) -> Option<Self> {
        match (object_kind, close_attempt) {
            (AidlObjectKind::Frontend, true) => Some(Self::Frontend),
            (AidlObjectKind::Frontend, false) => Some(Self::FrontendQuarantine),
            (AidlObjectKind::Lnb, true) => Some(Self::Lnb),
            (AidlObjectKind::Lnb, false) => Some(Self::LnbDropLeakRecord),
            (
                AidlObjectKind::Tuner
                | AidlObjectKind::Demux
                | AidlObjectKind::Filter
                | AidlObjectKind::Dvr
                | AidlObjectKind::Descrambler,
                _,
            ) => None,
        }
    }

    pub(crate) fn object_kind(self) -> AidlObjectKind {
        match self {
            Self::Frontend | Self::FrontendQuarantine => AidlObjectKind::Frontend,
            Self::Lnb | Self::LnbDropLeakRecord => AidlObjectKind::Lnb,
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
