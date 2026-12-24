//! Routers and their selects. A router's program works out which keys its
//! event is for, queues the selects of those keys as hits, and leaves the
//! event in its own slot. Marking goes on from the hits (`routing`), and
//! each select clones the event out of the router's slot.
//!
//! A router's parts are its chain, its keys function, its table of selects
//! by key, and the keys of its last event, in a buffer it reuses. A select's
//! one part is its key.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use super::Marker;
use crate::build::BuildContext;
use crate::engine::{Cx, NodeOps, Ops, clear_slot, part};
use crate::mode::Mode;
use crate::source::Source;

/// The live selects of each key. Collection takes a select out when it
/// frees it, so a node here is never one that took over a freed slot.
pub(crate) type Table<K> = BTreeMap<K, Vec<u32>>;

const TABLE: usize = 2;
const KEYS: usize = 3;

pub(crate) struct RouterNode<S, K, F>(Marker<(S, K, F)>);

fn eval_router<M, S, K, F>(parts: &mut [M::Carrier], b: &mut BuildContext<M>, me: u32)
where
    M: Mode,
    S: Source,
    S::Event: 'static,
    K: Ord + 'static,
    F: Fn(&S::Event, &mut Vec<K>) + 'static,
{
    let [chain, keys_of, table, keys] = parts else {
        unreachable!("portia engine: a router has four parts")
    };
    let Some(event) = part::<M, S>(chain).pull(&mut Cx { b: &mut *b }) else {
        return;
    };
    let keys = part::<M, Vec<K>>(keys);
    keys.clear();
    part::<M, F>(keys_of)(&event, keys);
    let table = part::<M, Table<K>>(table);
    // What an earlier router hit has been marked from by now, and one in
    // the new-node phase has only new selects, which marking doesn't reach.
    b.s.hits.clear();
    for key in &*keys {
        b.s.hits.extend(table.get(key).into_iter().flatten());
    }
    b.put_event(me, event);
}

fn forget<M: Mode, K: Ord + 'static>(parts: &mut [M::Carrier], live: &dyn Fn(u32) -> bool) {
    part::<M, Table<K>>(&mut parts[TABLE]).retain(|_, selects| {
        selects.retain(|&n| live(n));
        !selects.is_empty()
    });
}

impl<M, S, K, F> NodeOps<M> for RouterNode<S, K, F>
where
    M: Mode,
    S: Source,
    S::Event: 'static,
    K: Ord + 'static,
    F: Fn(&S::Event, &mut Vec<K>) + 'static,
{
    const OPS: Ops<M> = Ops {
        eval: eval_router::<M, S, K, F>,
        clear_slot: clear_slot::<M, S::Event>,
        forget: forget::<M, K>,
        ..Ops::<M>::DEFAULT
    };
}

/// A select: a stream node whose one dependency is its router.
pub(crate) struct SelectNode<A, K>(Marker<(A, K)>);

/// A select in the order was hit. One that runs because it was created at
/// this instant may not have been, so it looks for its key.
fn eval_select<M, A, K>(parts: &mut [M::Carrier], b: &mut BuildContext<M>, me: u32)
where
    M: Mode,
    A: Clone + 'static,
    K: Ord + 'static,
{
    let router = b.store.relations[me as usize].deps[0];
    if b.store.hot[router as usize].fired != b.tx {
        return;
    }
    if b.store.hot[me as usize].created == b.tx {
        let key = part::<M, K>(&mut parts[0]);
        if !part::<M, Vec<K>>(&mut b.program(router)[KEYS]).contains(key) {
            return;
        }
    }
    if let Some(event) = b.clone_event::<A>(router) {
        b.put_event(me, event);
    }
}

impl<M, A, K> NodeOps<M> for SelectNode<A, K>
where
    M: Mode,
    A: Clone + 'static,
    K: Ord + 'static,
{
    const OPS: Ops<M> = Ops {
        eval: eval_select::<M, A, K>,
        clear_slot: clear_slot::<M, A>,
        ..Ops::<M>::DEFAULT
    };
}

impl<M: Mode> BuildContext<M> {
    fn program(&mut self, n: u32) -> &mut [M::Carrier] {
        self.store.parts[n as usize]
            .as_deref_mut()
            .expect("portia engine: a node's program is in place")
    }

    /// Adds a new select to its router's table.
    pub(crate) fn enroll<K: Ord + 'static>(&mut self, router: u32, key: K, select: u32) {
        part::<M, Table<K>>(&mut self.program(router)[TABLE])
            .entry(key)
            .or_default()
            .push(select);
    }
}
