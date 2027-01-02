use super::demux::{PreparedStreamBoundary, RecordDvrFilterRelationTxn};
use super::source_boundary::PreparedSourceRelationMutation;

fn forbidden_owner(owner: RecordDvrFilterRelationTxn) {
    let _ = RecordDvrFilterRelationTxn { ..owner };
}

fn forbidden_stream(prepared: PreparedStreamBoundary) {
    let _ = PreparedStreamBoundary { ..prepared };
}

fn forbidden_source(prepared: PreparedSourceRelationMutation) {
    let _ = PreparedSourceRelationMutation { ..prepared };
}
