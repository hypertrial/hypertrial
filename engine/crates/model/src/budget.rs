//! The shared spending cap. A call reserves its worst-case cost before it is sent and settles to what it actually
//! cost, so concurrent calls cannot together spend more than the cap.

use hypertrial_contracts::Cost;
use std::fmt;
use std::sync::{Mutex, MutexGuard, PoisonError};

#[derive(Debug)]
struct Ledger {
    cap: u64,
    spent: u64,
    reserved: u64,
    /// Set when a provider reported more tokens than a reservation allowed. Nothing more may be reserved.
    exhausted: bool,
}

/// A spending cap that threads can share through an `Arc`. Money moves in two steps: a call reserves its worst case
/// before it is sent, and settles to its actual cost afterwards. Spent plus reserved stays within the cap, except when
/// a provider reports more usage than the request allowed. That spend is still recorded in full, and the budget then
/// refuses every further call.
pub struct Budget {
    ledger: Mutex<Ledger>,
}

impl Budget {
    /// A budget with `cap` to spend and nothing spent yet.
    pub fn new(cap: Cost) -> Self {
        Self {
            ledger: Mutex::new(Ledger {
                cap: cap.micro_dollars(),
                spent: 0,
                reserved: 0,
                exhausted: false,
            }),
        }
    }

    /// A budget that starts with `prior` already spent, such as the spend [`crate::spend_so_far`] reads from a transfer
    /// log. A restarted run cannot spend past `cap` in total.
    pub fn resumed(cap: Cost, prior: Cost) -> Self {
        let budget = Self::new(cap);
        budget
            .ledger
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .spent = prior.micro_dollars();
        budget
    }

    /// The cap the budget was created with.
    pub fn cap(&self) -> Cost {
        Cost::from_micro_dollars(self.lock().cap)
    }

    /// What settled calls have cost.
    pub fn spent(&self) -> Cost {
        Cost::from_micro_dollars(self.lock().spent)
    }

    /// What is left for new calls: the cap less what is spent and reserved, and never below zero.
    pub fn remaining(&self) -> Cost {
        let ledger = self.lock();
        Cost::from_micro_dollars(remaining(&ledger))
    }

    /// Marks the budget exhausted: nothing more may be reserved. The cap bounds reservations, and a call that cost more
    /// than its reservation has already spent what it spent, so the run stops here.
    pub fn exhaust(&self) {
        self.lock().exhausted = true;
    }

    /// Sets a new cap and clears exhaustion. Only a logged cap override calls this.
    pub(crate) fn override_cap(&self, cap: Cost) {
        let mut ledger = self.lock();
        ledger.cap = cap.micro_dollars();
        ledger.exhausted = false;
    }

    /// Holds `amount` for one call. Refused, with nothing held, when `amount` exceeds what remains.
    pub(crate) fn reserve(&self, amount: u64) -> Result<Reservation<'_>, BudgetError> {
        let mut ledger = self.lock();
        let left = remaining(&ledger);
        if amount > left {
            return Err(BudgetError {
                required: Cost::from_micro_dollars(amount),
                remaining: Cost::from_micro_dollars(left),
            });
        }
        ledger.reserved = ledger.reserved.saturating_add(amount);
        Ok(Reservation {
            budget: self,
            amount,
            settled: false,
        })
    }

    fn lock(&self) -> MutexGuard<'_, Ledger> {
        // A panic while the lock was held cannot leave the ledger in a state that spends more than it should, so a
        // poisoned lock is read as it is.
        self.ledger.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn remaining(ledger: &Ledger) -> u64 {
    if ledger.exhausted {
        return 0;
    }
    ledger
        .cap
        .saturating_sub(ledger.spent)
        .saturating_sub(ledger.reserved)
}

impl fmt::Debug for Budget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Budget")
            .field("cap", &self.cap())
            .field("spent", &self.spent())
            .field("remaining", &self.remaining())
            .finish()
    }
}

/// A call was refused before it was sent because its worst-case cost is more than what remains.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BudgetError {
    required: Cost,
    remaining: Cost,
}

impl BudgetError {
    /// The worst-case cost of the refused call.
    pub fn required(&self) -> Cost {
        self.required
    }

    /// What remained when the call was refused.
    pub fn remaining(&self) -> Cost {
        self.remaining
    }
}

impl fmt::Display for BudgetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the call's worst-case cost of {} USD exceeds the {} USD remaining",
            self.required, self.remaining
        )
    }
}

impl std::error::Error for BudgetError {}

/// An amount held for one call. Settle it with the call's actual cost. If it is dropped unsettled, it settles at the
/// full amount held, so a call that panics or returns early still counts as spent.
#[derive(Debug)]
pub(crate) struct Reservation<'a> {
    budget: &'a Budget,
    amount: u64,
    settled: bool,
}

impl Reservation<'_> {
    /// Releases the hold and records `actual` as spent.
    pub(crate) fn settle(mut self, actual: u64) {
        self.settled = true;
        self.apply(actual);
    }

    fn apply(&self, actual: u64) {
        let mut ledger = self.budget.lock();
        ledger.reserved = ledger.reserved.saturating_sub(self.amount);
        ledger.spent = ledger.spent.saturating_add(actual);
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        if !self.settled {
            self.apply(self.amount);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::thread;

    fn budget(cap: u64) -> Budget {
        Budget::new(Cost::from_micro_dollars(cap))
    }

    #[test]
    fn settling_moves_the_reserved_amount_to_spent() {
        let budget = budget(100);
        let reservation = budget.reserve(60).expect("fits");
        assert_eq!(budget.remaining().micro_dollars(), 40);
        reservation.settle(25);
        assert_eq!(budget.spent().micro_dollars(), 25);
        assert_eq!(budget.remaining().micro_dollars(), 75);
    }

    #[test]
    fn a_reservation_that_does_not_fit_is_refused_and_holds_nothing() {
        let budget = budget(100);
        let error = budget.reserve(101).expect_err("over the cap");
        assert_eq!(error.required().micro_dollars(), 101);
        assert_eq!(error.remaining().micro_dollars(), 100);
        assert_eq!(budget.remaining().micro_dollars(), 100);
    }

    #[test]
    fn a_dropped_reservation_is_charged_in_full() {
        let budget = budget(100);
        {
            let _reservation = budget.reserve(30).expect("fits");
        }
        assert_eq!(budget.spent().micro_dollars(), 30);
        assert_eq!(budget.remaining().micro_dollars(), 70);
    }

    #[test]
    fn overspend_is_recorded_and_the_budget_then_refuses_everything() {
        let budget = budget(100);
        budget.reserve(10).expect("fits").settle(500);
        assert_eq!(
            budget.spent().micro_dollars(),
            500,
            "the money was spent, so it is recorded"
        );
        assert_eq!(
            budget.remaining().micro_dollars(),
            0,
            "remaining never goes negative"
        );
        assert!(budget.reserve(1).is_err());
    }

    #[test]
    fn threads_never_hold_more_than_the_cap() {
        let budget = Arc::new(budget(100));
        let handles: Vec<_> = (0..40)
            .map(|_| {
                let budget = Arc::clone(&budget);
                thread::spawn(move || match budget.reserve(10) {
                    Ok(reservation) => {
                        reservation.settle(10);
                        true
                    }
                    Err(_) => false,
                })
            })
            .collect();
        let granted = handles
            .into_iter()
            .map(|handle| handle.join().expect("no panic"))
            .filter(|granted| *granted)
            .count();
        assert_eq!(granted, 10);
        assert_eq!(budget.spent().micro_dollars(), 100);
    }

    #[test]
    fn the_debug_form_shows_amounts_only() {
        let text = format!("{:?}", budget(5));
        assert!(text.contains("cap"));
        assert!(text.contains("remaining"));
    }
}
