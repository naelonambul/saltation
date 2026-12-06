pub mod accounts;
pub mod atm;
pub mod cards;
pub mod deposits;
pub mod inbound;
pub mod internal;
pub mod loans;
pub mod movements;
mod ops;
pub mod payees;
pub mod transfers;
pub use ops::{CoreFuture, CoreOps};

#[derive(Debug)]
pub enum MovementDispatchError {
    ClosedBusinessDay,
    Busy,
}
