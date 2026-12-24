//! Routers in the marking phase.
//!
//! Marking orders what an event reaches before anything runs, but which of
//! a router's selects an event is for isn't known until the router has run.
//! So marking stops at each router. Then each one runs early, by pull, and
//! marking goes on from the selects it hit. The rest are never touched, so
//! an event costs what it reaches, however many selects there are.
//!
//! A router can run only once everything upstream of it is marked, so not
//! while another one that waits is upstream of it: what lies between them
//! isn't marked yet. Routers therefore run in order of rank, the most
//! routers on any path upstream, which is higher downstream than upstream.
//!
//! A read that follows no dependency, a switch's inner, can look behind a
//! router that no rank puts first. It resolves the routers upstream of what
//! it reads before it reads it.

use core::mem;

use super::{ROUTER, START};
use crate::build::BuildContext;
use crate::mode::Mode;

impl<M: Mode> BuildContext<M> {
    /// Runs every router marking stopped at, and the ones it reaches from
    /// there.
    #[cold]
    #[inline(never)]
    pub(super) fn resolve_routers(&mut self) {
        // Below `START` and above every position: the evaluation loop
        // hasn't begun.
        self.s.cursor = START - 1;
        while !self.s.routers.is_empty() {
            let next = match self.s.routers.len() {
                1 => 0,
                waiting => (0..waiting)
                    .min_by_key(|&at| self.rank(self.s.routers[at]))
                    .expect("portia engine: a router is waiting"),
            };
            self.resolve_router(next);
        }
    }

    /// Runs the waiting router at `at`, and marks on from what it hit.
    fn resolve_router(&mut self, at: usize) {
        let router = self.s.routers.swap_remove(at);
        // Running it can resolve another router first, so the hits are
        // its own only from here on.
        self.ensure(router);
        let mut hits = mem::take(&mut self.s.hits);
        for select in hits.drain(..) {
            self.mark_select(select);
        }
        self.s.hits = hits;
    }

    /// `ensure`, for a node that its reader doesn't depend on: during
    /// marking, a router that still waits may be upstream of it, and runs
    /// first.
    pub(super) fn ensure_unordered(&mut self, x: u32) {
        while !self.s.routers.is_empty() {
            let epoch = self.visit_upstream(x);
            let mut next = None;
            for at in 0..self.s.routers.len() {
                let router = self.s.routers[at];
                if self.store.cold[router as usize].visit == epoch {
                    let rank = self.rank(router);
                    if next.is_none_or(|(least, _)| rank < least) {
                        next = Some((rank, at));
                    }
                }
            }
            match next {
                Some((_, at)) => self.resolve_router(at),
                None => break,
            }
        }
        self.ensure(x);
    }

    /// Stamps `x` and everything upstream of it with a new visit epoch.
    fn visit_upstream(&mut self, x: u32) -> u64 {
        self.s.visit_epoch += 1;
        let epoch = self.s.visit_epoch;
        let BuildContext { store, s, .. } = self;
        s.search.clear();
        s.search.push((x, 0));
        store.cold[x as usize].visit = epoch;
        while let Some((n, _)) = s.search.pop() {
            for &d in &store.relations[n as usize].deps {
                let cold = &mut store.cold[d as usize];
                if cold.visit != epoch {
                    cold.visit = epoch;
                    s.search.push((d, 0));
                }
            }
        }
        epoch
    }

    /// `n` depends on another node than it did. The search that ranks a node
    /// ranks everything upstream of it, so if `n` has no rank, no node with
    /// one is downstream of it, and every rank stays good.
    pub(super) fn unrank(&mut self, n: u32) {
        if self.store.cold[n as usize].ranked == self.s.shape + 1 {
            self.s.shape += 1;
        }
    }

    /// The most routers on any one path upstream of `x`. Kept on every node
    /// the search passes until the graph's shape changes, so the search
    /// passes each node once per shape. A new node changes no older node's
    /// rank, since none depends on it until a switch moves.
    fn rank(&mut self, x: u32) -> u32 {
        let BuildContext { store, s, .. } = self;
        // 0 is the stamp of a node never ranked.
        let shape = s.shape + 1;
        if store.cold[x as usize].ranked != shape {
            store.cold[x as usize].rank = 0;
            s.search.clear();
            s.search.push((x, 0));
            while let Some(top) = s.search.last_mut() {
                let n = top.0 as usize;
                let Some(&d) = store.relations[n].deps.get(top.1 as usize) else {
                    store.cold[n].ranked = shape;
                    s.search.pop();
                    continue;
                };
                let d = d as usize;
                if store.cold[d].ranked == shape {
                    top.1 += 1;
                    let through = u32::from(store.hot[d].flags & ROUTER != 0);
                    let rank = store.cold[d].rank + through;
                    store.cold[n].rank = store.cold[n].rank.max(rank);
                } else {
                    // Looked at again once it has its rank.
                    store.cold[d].rank = 0;
                    s.search.push((d as u32, 0));
                }
            }
        }
        store.cold[x as usize].rank
    }
}
