#[cfg(test)]
use maleicacid_tuner_hal2_common::HalError;
#[cfg(test)]
use maleicacid_tuner_hal2_control_core::{
    WorkerRuntimeReaperGroupUpdate, WorkerRuntimeReaperQueue, WorkerRuntimeReaperReservation,
};
#[cfg(test)]
use maleicacid_tuner_hal2_device::{
    FrontendLivePumpOwner, FrontendWorkerPreparedSubmitTicket, FrontendWorkerStopTicket,
    PreparedFrontendLivePump,
};

#[test]
fn prepared_frontend_live_pump_is_opaque_single_use_contract() {
    static_assertions::assert_not_impl_any!(PreparedFrontendLivePump: Clone, Copy);

    fn activate_by_value(prepared: PreparedFrontendLivePump) -> FrontendLivePumpOwner {
        prepared.activate()
    }

    let _: fn(PreparedFrontendLivePump) -> FrontendLivePumpOwner = activate_by_value;
}

#[test]
fn frontend_worker_stop_ticket_is_opaque_single_use_contract() {
    static_assertions::assert_not_impl_any!(FrontendWorkerStopTicket: Clone, Copy);
    static_assertions::assert_not_impl_any!(FrontendWorkerPreparedSubmitTicket: Clone, Copy);
}

#[test]
fn worker_reaper_reservation_is_opaque_single_use_contract() {
    type Queue = WorkerRuntimeReaperQueue<u32, u32, ()>;
    type Reservation = WorkerRuntimeReaperReservation<u32, u32>;

    static_assertions::assert_not_impl_any!(Reservation: Clone, Copy);

    fn release_by_value(queue: &Queue, reservation: Reservation) -> Result<(), HalError> {
        queue.release_reservation(reservation)
    }

    type Update = WorkerRuntimeReaperGroupUpdate<u32, u32>;
    static_assertions::assert_not_impl_any!(Update: Clone, Copy);
    let _: fn(Update, u32) -> Result<(), HalError> = Update::update;
    fn transfer_by_value(queue: &Queue, reservation: Reservation) -> Result<Update, HalError> {
        queue.enqueue_with_reservation((), reservation)
    }

    let _: fn(&Queue, Reservation) -> Result<(), HalError> = release_by_value;
    let _: fn(&Queue, Reservation) -> Result<Update, HalError> = transfer_by_value;
    let _: fn(&Queue, &u32) -> Result<Option<u32>, HalError> = Queue::pending_value;
    let _: fn(&mut Reservation, u32) -> Result<(), HalError> = Reservation::update_group_value;
}
