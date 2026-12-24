//! [`Router`]: one stream dispatched to many consumers by key.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::fmt;
use core::marker::PhantomData;

use crate::builder::{Builder, Plane, Stores};
use crate::engine::nodes::router::{RouterNode, SelectNode};
use crate::engine::{Kind, ROUTER};
use crate::mode::Erase;
use crate::source::Source;
use crate::token::{Stream, Token};
use crate::trace::{Trace, Tracer};

/// Sends each event of one stream to the consumers it's for, by key.
///
/// You say which keys an event is for when you build the router, and each
/// consumer [`select`](Router::select)s the key it wants:
///
/// ```
/// use portia::prelude::*;
/// use portia::Router;
///
/// let mut graph = Runtime::local();
/// let (moves_in, players) = graph.build(|b| {
///     let (moves, moves_in) = b.input::<(usize, i32)>();
///     let router = Router::new(b, moves, |(player, _), keys| keys.push(*player));
///     let players: Vec<Cell<i32>> = (0..4)
///         .map(|player| {
///             router
///                 .select(b, player)
///                 .accumulate(b, 0, |(_, steps), at| at + steps)
///         })
///         .collect();
///     (moves_in, players)
/// });
/// graph.send(moves_in, (2, 5));
/// graph.send(moves_in, (0, 1));
/// graph.send(moves_in, (2, -1));
/// let at: Vec<i32> = players.iter().map(|p| *graph.sample(*p)).collect();
/// assert_eq!(at, [1, 0, 4, 0]);
/// ```
///
/// A select carries what a [`filter`](Source::filter) on its key would, at
/// the same instants. The difference is what an event costs. With a filter
/// for each consumer, every event runs all of them. With a router, an event
/// runs only the consumers it's for, and finding each one is a lookup in an
/// ordered map.
///
/// An event can be for several keys, or for none, and a key nobody has
/// selected is ignored. Each select clones the event, so put a large one in
/// an [`Rc`](alloc::rc::Rc) or an [`Arc`](alloc::sync::Arc).
///
/// # Selecting in a construct
///
/// Selects can come and go while the graph runs, and one that nothing uses
/// any more is collected. The usual way to add them is a
/// [`construct`](Source::construct), whose closure captures the router. The
/// collector can't see inside a closure, so declare the router with
/// [`depends`](Builder::depends). Otherwise it's collected, and the next
/// `select` panics with a stale token:
///
/// ```
/// use portia::prelude::*;
/// use portia::Router;
///
/// /// A counter for each name that's opened, bumped by name.
/// fn counters(
///     b: &mut Portable<'_>,
///     open: Stream<String>,
///     bumps: Stream<String>,
/// ) -> Stream<Cell<u32>> {
///     let router = Router::new(b, bumps, |name: &String, keys| keys.push(name.clone()));
///     let opened = open.construct(b, move |b, name| {
///         router.select(b, name).accumulate(b, 0, |_, n| n + 1)
///     });
///     b.depends(&opened, &[&router]);
///     opened
/// }
///
/// let mut graph = Runtime::threaded();
/// let (open_in, bumps_in, newest) = graph.build(|b| {
///     let (open, open_in) = b.input();
///     let (bumps, bumps_in) = b.input();
///     let none = b.constant(0);
///     let newest = counters(&mut b.portable(), open, bumps).hold(b, none);
///     (open_in, bumps_in, newest.switch_cell(b))
/// });
/// graph.set_collect_after_every_unit(true); // a test setting
/// graph.send(open_in, "ada".to_string());
/// graph.send(bumps_in, "ada".to_string());
/// graph.send(bumps_in, "grace".to_string());
/// assert_eq!(*graph.sample(newest), 1);
/// ```
pub struct Router<K, A> {
    token: Token,
    selects: PhantomData<fn(K) -> A>,
}

impl<K, A> Clone for Router<K, A> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<K, A> Copy for Router<K, A> {}

impl<K, A> fmt::Debug for Router<K, A> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Router").field(&self.token).finish()
    }
}

impl<K, A> Trace for Router<K, A> {
    fn trace(&self, tracer: &mut Tracer) {
        // Its token as a stream's, which visits it whatever `A` is.
        Stream::<A>::from_token(self.token).trace(tracer);
    }
}

impl<K: Ord + Clone + 'static, A: Clone + 'static> Router<K, A> {
    /// A router over `source`. `keys` pushes the keys an event is for onto
    /// the `Vec` it's given, which starts out empty. Pushing a key twice is
    /// the same as pushing it once.
    #[track_caller]
    pub fn new<C, S, F>(builder: &mut C, source: S, keys: F) -> Self
    where
        C: Builder + Stores<S> + Stores<F> + Stores<A> + Stores<K>,
        S: Source<Event = A>,
        F: Fn(&A, &mut Vec<K>) + 'static,
    {
        let (dependency, reach) = builder.reach_of(&source);
        let data = Plane::Slot(<C as Stores<A>>::erase(Erase::Slot));
        let parts: Box<[C::Erased]> = Box::new([
            <C as Stores<S>>::erase(Erase::Value(source)),
            <C as Stores<F>>::erase(Erase::Value(keys)),
            <C as Stores<K>>::erase(Erase::Table),
            <C as Stores<K>>::erase(Erase::Keys),
        ]);
        let n = builder.make::<RouterNode<S, K, F>>(
            Kind::Router,
            data,
            parts,
            &[dependency],
            ROUTER,
            reach,
        );
        Router {
            token: builder.token_of(n),
            selects: PhantomData,
        }
    }

    /// The events for `key`, from this instant on: one built in a
    /// [`construct`](Source::construct) sees the event of the instant it's
    /// built at, if that event is for `key`.
    ///
    /// Selecting a key again gives another stream of the same events.
    #[track_caller]
    pub fn select<C>(&self, builder: &mut C, key: K) -> Stream<A>
    where
        C: Builder + Stores<A> + Stores<K>,
    {
        let router = builder.check_token(self.token);
        let data = Plane::Slot(<C as Stores<A>>::erase(Erase::Slot));
        let parts: Box<[C::Erased]> =
            Box::new([<C as Stores<K>>::erase(Erase::Value(key.clone()))]);
        let n =
            builder.make::<SelectNode<A, K>>(Kind::Stream, data, parts, &[router], 0, Vec::new());
        builder.enroll_select(router, key, n);
        Stream::from_token(builder.token_of(n))
    }
}
