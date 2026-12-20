//! Local probe, not for merging: what each collection did and how long
//! each phase took.

use std::cell::RefCell;
use std::vec::Vec;

#[derive(Clone, Copy, Debug)]
pub struct Collection {
    pub slots: usize,
    pub live_before: usize,
    pub freed: usize,
    pub free_before: usize,
    pub clear_ns: u64,
    pub mark_ns: u64,
    pub sweep_ns: u64,
    pub prune_ns: u64,
}

impl Collection {
    pub fn total_ns(&self) -> u64 {
        self.clear_ns + self.mark_ns + self.sweep_ns + self.prune_ns
    }
}

std::thread_local! {
    static LOG: RefCell<Vec<Collection>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn record(c: Collection) {
    LOG.with(|l| l.borrow_mut().push(c));
}

/// Takes every collection recorded on this thread since the last take.
pub fn take() -> Vec<Collection> {
    LOG.with(|l| core::mem::take(&mut *l.borrow_mut()))
}

/// The index a token names, for locality measurements.
pub fn index_of<T: crate::token::TokenRef>(t: &T) -> u32 {
    crate::token::sealed::Sealed::token(t).index
}
