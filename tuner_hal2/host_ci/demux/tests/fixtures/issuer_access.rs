use super::demux::{
    CommittedDvrQueueCleanup, CommittedFilterQueueCleanup, DvrQueueCleanupPlan,
    FilterQueueCleanupPlan, PreparedDvrFilterRelation,
};

fn forbidden_prepared_relation(prepared: PreparedDvrFilterRelation) {
    let _ = PreparedDvrFilterRelation { ..prepared };
}

fn forbidden_filter_plan(plan: FilterQueueCleanupPlan) {
    let _ = FilterQueueCleanupPlan { ..plan };
}

fn forbidden_filter_completion(committed: CommittedFilterQueueCleanup) {
    let _ = CommittedFilterQueueCleanup { ..committed };
}

fn forbidden_dvr_plan(plan: DvrQueueCleanupPlan) {
    let _ = DvrQueueCleanupPlan { ..plan };
}

fn forbidden_dvr_completion(committed: CommittedDvrQueueCleanup) {
    let _ = CommittedDvrQueueCleanup { ..committed };
}
