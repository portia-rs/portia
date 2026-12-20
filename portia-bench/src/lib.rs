//! Benchmark shapes and baselines (RFD 1, "What Fast Means").
//!
//! Each shape is a graph plus a driver, next to a hand-written imperative
//! baseline doing the same work. The bar is a factor of three against the
//! baseline on realistic per-node payloads of 50 to 100 nanoseconds; the
//! trivial-payload numbers are reported as information. The UI shape is the
//! one that collects: its screens are built at transaction time and thrown
//! away, so collection's cost is part of what it measures.
//!
//! [`build`] holds what the build benchmarks measure: one entrypoint's
//! calls, into a graph of a given size. [`growth`] holds what the `shapes`
//! bench's `growth` group measures: a build that crosses one of the
//! arena's doublings, next to one that doesn't and one that reserved.
//! [`aged`] holds what its `aged` group measures: the frame shape built
//! into an arena that has been through collections, next to the same
//! shape built contiguously.

pub mod aged;
pub mod build;
pub mod growth;

use std::cell::Cell as StdCell;
use std::hint::black_box;
use std::rc::Rc;

use portia::{BuildContext, Builder, Cell, Input, Listener, Local, Runtime, Shared, Source};

/// Rounds of [`payload`]: about 55 ns of the user's own work on the machine
/// the stage 1 bar was measured on.
pub const PAYLOAD_ROUNDS: u32 = 50;

/// A stand-in for the user's own work in a node function: a dependent chain
/// of multiplies the optimizer cannot fold.
#[inline(never)]
pub fn payload(x: u64) -> u64 {
    let mut h = black_box(x);
    for _ in 0..PAYLOAD_ROUNDS {
        h = (h ^ (h >> 29)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    }
    h
}

/// The three trivial adapter functions of the shallow shape.
#[inline(always)]
fn first(x: u64) -> u64 {
    x.wrapping_add(1)
}
#[inline(always)]
fn keep(x: &u64) -> bool {
    !x.is_multiple_of(7)
}
#[inline(always)]
fn last(x: u64) -> u64 {
    x.wrapping_mul(3)
}

/// The shallow shape: one input through three adapters into a hold, one
/// node, or with `share` two nodes and one real hop. `heavy` puts one
/// [`payload`] call in the first adapter.
pub struct Shallow {
    pub graph: Runtime,
    pub input: Input<u64>,
    pub out: Cell<u64>,
}

impl Shallow {
    pub fn new(share: bool, heavy: bool) -> Self {
        let mut graph = Runtime::local();
        let (input, out) = graph.build(|b| {
            let (numbers, input) = b.input::<u64>();
            let mapped = numbers.map(move |x| if heavy { payload(x) } else { first(x) });
            let out = if share {
                mapped.share(b).filter(keep).map(last).hold(b, 0u64)
            } else {
                mapped.filter(keep).map(last).hold(b, 0u64)
            };
            (input, out)
        });
        Shallow { graph, input, out }
    }

    /// One transaction.
    #[inline]
    pub fn send(&mut self, x: u64) {
        self.graph.send(self.input, x);
    }

    pub fn value(&self) -> u64 {
        *self.graph.sample(self.out)
    }
}

/// The shallow baseline: the same functions as plain calls into a variable.
pub struct ShallowBaseline {
    pub held: u64,
    pub heavy: bool,
}

impl ShallowBaseline {
    #[inline]
    pub fn send(&mut self, x: u64) {
        let x = if self.heavy { payload(x) } else { first(x) };
        if keep(&x) {
            self.held = last(x);
        }
    }
}

/// Inputs of the frame shape.
pub const FRAME_INPUTS: usize = 1000;

/// The frame shape: a thousand inputs per transaction into ten thousand
/// nodes, all of them affected. Per input, ten nodes: the input, its share,
/// a mapped branch, its merge with a second branch, the merge's share, a
/// hold of it, a snapshot of that hold into a second hold, a filtered node
/// and its hold, and a gated hold.
pub struct Frame {
    pub graph: Runtime,
    pub inputs: Vec<Input<u64>>,
    pub outs: Vec<Cell<u64>>,
}

impl Frame {
    pub fn new() -> Self {
        Self::with_inputs(FRAME_INPUTS)
    }

    /// The frame shape with `n` inputs in place of [`FRAME_INPUTS`].
    pub fn with_inputs(n: usize) -> Self {
        Self::build_into(Runtime::local(), n)
    }

    /// The frame shape with `n` inputs, built into `graph`: into the slots
    /// its collections freed, if it has any, as a new node always is.
    pub fn build_into(mut graph: Runtime, n: usize) -> Self {
        let (inputs, outs) = graph.build(|b| {
            let (open, _open_in) = b.input_cell(true);
            let mut inputs = Vec::with_capacity(n);
            let mut outs = Vec::with_capacity(n * 4);
            for _ in 0..n {
                let (x, x_in) = b.input::<u64>();
                let x = x.share(b);
                let left = x.map(|v| v + 1).share(b);
                let both = left.merge(b, x.map(|v| v * 2), |l, r| l ^ r).share(b);
                let held = both.hold(b, 0u64);
                let scaled = both.snapshot(held, |v, h| v.wrapping_add(*h)).hold(b, 0u64);
                let odd = both.filter(|v| v % 2 == 1).node(b);
                let odd = odd.hold(b, 0u64);
                let gated = x.gate(open).hold(b, 0u64);
                inputs.push(x_in);
                outs.extend([held, scaled, odd, gated]);
            }
            (inputs, outs)
        });
        Frame {
            graph,
            inputs,
            outs,
        }
    }

    /// One transaction: every input sends.
    pub fn frame(&mut self, k: u64) {
        let inputs = &self.inputs;
        self.graph.transaction(|tx| {
            for (i, input) in inputs.iter().enumerate() {
                tx.send(*input, k + i as u64);
            }
        });
    }

    /// The frame's sends unbatched: one transaction per input, through
    /// [`Runtime::send`]. The propagation work is the frame's, so the
    /// difference from [`frame`](Frame::frame) is the fixed cost of
    /// [`FRAME_INPUTS`] − 1 extra transactions on a large graph.
    pub fn unbatched_send(&mut self, k: u64) {
        for (i, input) in self.inputs.iter().enumerate() {
            self.graph.send(*input, k + i as u64);
        }
    }

    /// [`unbatched_send`](Frame::unbatched_send) through
    /// [`Runtime::transaction`] with one send each, so the difference
    /// between the two is what the multi-send API costs over `send`.
    pub fn unbatched_transaction(&mut self, k: u64) {
        for (i, input) in self.inputs.iter().enumerate() {
            self.graph.transaction(|tx| tx.send(*input, k + i as u64));
        }
    }

    /// One transaction: the first `n` inputs send.
    pub fn batch(&mut self, n: usize, k: u64) {
        let inputs = &self.inputs[..n];
        self.graph.transaction(|tx| {
            for (i, input) in inputs.iter().enumerate() {
                tx.send(*input, k + i as u64);
            }
        });
    }

    /// [`batch`](Frame::batch)'s sends unbatched, through [`Runtime::send`].
    pub fn unbatched_batch(&mut self, n: usize, k: u64) {
        for (i, input) in self.inputs[..n].iter().enumerate() {
            self.graph.send(*input, k + i as u64);
        }
    }

    pub fn checksum(&self) -> u64 {
        sum_of(&self.graph, &self.outs)
    }
}

/// The sum of `outs`' values, wrapping.
fn sum_of(graph: &Runtime, outs: &[Cell<u64>]) -> u64 {
    outs.iter()
        .fold(0u64, |acc, c| acc.wrapping_add(*graph.sample(*c)))
}

impl Default for Frame {
    fn default() -> Self {
        Self::new()
    }
}

/// The frame baseline: a loop over the values doing the same work into
/// plain state.
pub struct FrameBaseline {
    pub held: Vec<[u64; 4]>,
}

impl FrameBaseline {
    pub fn new() -> Self {
        FrameBaseline {
            held: vec![[0; 4]; FRAME_INPUTS],
        }
    }

    pub fn frame(&mut self, k: u64) {
        for (i, state) in self.held.iter_mut().enumerate() {
            let x = k + i as u64;
            let both = (x + 1) ^ (x * 2);
            let before = state[0];
            state[0] = both;
            state[1] = both.wrapping_add(before);
            if both % 2 == 1 {
                state[2] = both;
            }
            state[3] = x;
        }
    }

    pub fn checksum(&self) -> u64 {
        self.held
            .iter()
            .flatten()
            .fold(0u64, |acc, v| acc.wrapping_add(*v))
    }
}

impl Default for FrameBaseline {
    fn default() -> Self {
        Self::new()
    }
}

/// Listeners on the fan-out shape.
pub const LISTENERS: usize = 64;

/// The fan-out shape: one input, shared, and [`LISTENERS`] listeners on
/// it, each adding the event to a sum. One send calls every listener, so
/// the shape measures listener dispatch, which checks each listener's
/// guard is live before its call and again after.
pub struct FanOut {
    pub graph: Runtime,
    pub input: Input<u64>,
    pub sum: Rc<StdCell<u64>>,
    pub listeners: Vec<Listener>,
}

impl FanOut {
    pub fn new() -> Self {
        let mut graph = Runtime::local();
        let (input, numbers) = graph.build(|b| {
            let (numbers, input) = b.input::<u64>();
            let numbers: Shared<u64> = numbers.share(b);
            (input, numbers)
        });
        let sum = Rc::new(StdCell::new(0u64));
        let listeners = (0..LISTENERS)
            .map(|_| {
                let sum = sum.clone();
                graph.listen(numbers, move |n| sum.set(sum.get().wrapping_add(n)))
            })
            .collect();
        FanOut {
            graph,
            input,
            sum,
            listeners,
        }
    }

    /// One transaction.
    #[inline]
    pub fn send(&mut self, x: u64) {
        self.graph.send(self.input, x);
    }

    pub fn sum(&self) -> u64 {
        self.sum.get()
    }
}

impl Default for FanOut {
    fn default() -> Self {
        Self::new()
    }
}

/// The fan-out baseline: the same closures, boxed, called in a loop.
pub struct FanOutBaseline {
    pub sum: Rc<StdCell<u64>>,
    pub calls: Vec<Box<dyn FnMut(u64)>>,
}

impl FanOutBaseline {
    pub fn new() -> Self {
        let sum = Rc::new(StdCell::new(0u64));
        let calls = (0..LISTENERS)
            .map(|_| {
                let sum = sum.clone();
                Box::new(move |n: u64| sum.set(sum.get().wrapping_add(n))) as Box<dyn FnMut(u64)>
            })
            .collect();
        FanOutBaseline { sum, calls }
    }

    #[inline]
    pub fn send(&mut self, x: u64) {
        for call in &mut self.calls {
            call(x);
        }
    }

    pub fn sum(&self) -> u64 {
        self.sum.get()
    }
}

impl Default for FanOutBaseline {
    fn default() -> Self {
        Self::new()
    }
}

/// Nodes in each screen of the UI shape.
pub const SCREEN_NODES: usize = 100;

/// What the UI shape's graph is built beside.
#[derive(Clone, Copy, Debug)]
pub enum Beside {
    /// Nothing: a fresh runtime.
    Nothing,
    /// The frame shape's 10,002 nodes, live and quiet. Collection walks
    /// them, and the automatic policy waits for allocation to catch up
    /// with them before it collects.
    Frame,
    /// The frame shape's nodes, and every tick sends each of its inputs in
    /// the tick's transaction, as [`Frame::frame`] does: ten thousand old
    /// nodes fire on every tick. Prototype: the generational policy's
    /// remembered set at its largest.
    TickingFrame,
}

/// The UI shape: a screen that a switch replaces, and collection frees
/// (portia-rs/portia#25). Each `show` event constructs a new screen of
/// [`SCREEN_NODES`] holds driven by `ticks`, and a hold of the screens,
/// switched, keeps the latest one alive. The screen it replaces is
/// garbage, but until a collection frees it, it is still one of `ticks`'
/// dependents, so every tick runs it too. Collection runs under the
/// automatic policy, so how long dead screens run, and what freeing them
/// costs, are both part of what the shape measures.
pub struct Ui {
    pub graph: Runtime,
    pub show: Input<u64>,
    pub ticks: Input<u64>,
    pub current: Cell<u64>,
    /// The frame's inputs, which every tick sends: empty unless beside a
    /// ticking frame.
    pub frame_inputs: Vec<Input<u64>>,
    /// The frame's outputs: empty beside nothing.
    pub frame_outs: Vec<Cell<u64>>,
}

impl Ui {
    pub fn new(beside: Beside) -> Self {
        let (mut graph, frame_inputs, frame_outs) = match beside {
            Beside::Nothing => (Runtime::local(), Vec::new(), Vec::new()),
            Beside::Frame => {
                let frame = Frame::new();
                (frame.graph, Vec::new(), frame.outs)
            }
            Beside::TickingFrame => {
                let frame = Frame::new();
                (frame.graph, frame.inputs, frame.outs)
            }
        };
        let (show, ticks, current) = graph.build(|b| {
            let (ticks, ticks_in) = b.input::<u64>();
            let ticks = ticks.share(b);
            let (show, show_in) = b.input::<u64>();
            let screens = show.construct(b, move |b, x: u64| screen(b, ticks, x));
            b.depends(&screens, &[&ticks]);
            let blank = b.constant(0u64);
            let current = screens.hold(b, blank).switch_cell(b);
            (show_in, ticks_in, current)
        });
        Ui {
            graph,
            show,
            ticks,
            current,
            frame_inputs,
            frame_outs,
        }
    }

    /// One screen change: a transaction that builds a new screen and
    /// leaves the old one for collection.
    #[inline]
    pub fn show(&mut self, x: u64) {
        self.graph.send(self.show, x);
    }

    /// One tick: a transaction that steps every hold of the current
    /// screen, and of every replaced screen not yet collected. Beside a
    /// ticking frame, the same transaction is the frame's `frame(t)`.
    #[inline]
    pub fn tick(&mut self, t: u64) {
        if self.frame_inputs.is_empty() {
            self.graph.send(self.ticks, t);
            return;
        }
        let (ticks, inputs) = (self.ticks, &self.frame_inputs);
        self.graph.transaction(|tx| {
            tx.send(ticks, t);
            for (i, input) in inputs.iter().enumerate() {
                tx.send(*input, t + i as u64);
            }
        });
    }

    pub fn value(&self) -> u64 {
        *self.graph.sample(self.current)
    }

    /// The frame's checksum, as [`Frame::checksum`]: zero beside nothing,
    /// and beside a quiet frame.
    pub fn frame_checksum(&self) -> u64 {
        sum_of(&self.graph, &self.frame_outs)
    }
}

/// One screen, shown with `x`: a hold of `ticks` offset by `x`, then
/// holds that each snapshot the one before, [`SCREEN_NODES`] in all.
fn screen(b: &mut BuildContext<Local>, ticks: Shared<u64>, x: u64) -> Cell<u64> {
    let mut held = ticks.map(move |t| t.wrapping_add(x)).hold(b, x);
    for _ in 1..SCREEN_NODES {
        held = ticks.snapshot(held, |t, before| t ^ *before).hold(b, 0u64);
    }
    held
}

/// The UI baseline: a screen's holds as a `Vec`, a new one for each
/// screen, stepped in the same order a transaction would. Empty until the
/// first screen, when the shape shows its blank constant.
pub struct UiBaseline {
    /// What the current screen was shown with.
    pub shown: u64,
    pub screen: Vec<u64>,
}

impl UiBaseline {
    pub fn new() -> Self {
        UiBaseline {
            shown: 0,
            screen: Vec::new(),
        }
    }

    #[inline]
    pub fn show(&mut self, x: u64) {
        let mut screen = vec![0; SCREEN_NODES];
        screen[0] = x;
        self.shown = x;
        self.screen = screen;
    }

    /// Each hold takes the tick against the value the hold before it had
    /// before the tick, so the holds step from the last to the first.
    #[inline]
    pub fn tick(&mut self, t: u64) {
        for i in (1..self.screen.len()).rev() {
            self.screen[i] = t ^ self.screen[i - 1];
        }
        if let Some(first) = self.screen.first_mut() {
            *first = t.wrapping_add(self.shown);
        }
    }

    pub fn value(&self) -> u64 {
        self.screen.last().copied().unwrap_or(0)
    }
}

impl Default for UiBaseline {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shallow_shapes_agree_with_their_baseline() {
        for heavy in [false, true] {
            let mut base = ShallowBaseline { held: 0, heavy };
            let mut plain = Shallow::new(false, heavy);
            let mut shared = Shallow::new(true, heavy);
            for x in 0..500 {
                base.send(x);
                plain.send(x);
                shared.send(x);
            }
            assert_eq!(plain.value(), base.held);
            assert_eq!(shared.value(), base.held);
        }
    }

    #[test]
    fn the_frame_shape_agrees_with_its_baseline() {
        let mut frame = Frame::new();
        let mut send = Frame::new();
        let mut transaction = Frame::new();
        let mut base = FrameBaseline::new();
        assert_eq!(frame.graph.live_nodes(), 2 + FRAME_INPUTS * 10);
        for k in 0..5 {
            frame.frame(k);
            send.unbatched_send(k);
            transaction.unbatched_transaction(k);
            base.frame(k);
        }
        // The inputs' islands are independent, so batching cannot change
        // the result.
        assert_eq!(frame.checksum(), base.checksum());
        assert_eq!(send.checksum(), base.checksum());
        assert_eq!(transaction.checksum(), base.checksum());
    }

    #[test]
    fn a_batch_agrees_with_its_sends_unbatched() {
        let mut batched = Frame::with_inputs(300);
        let mut unbatched = Frame::with_inputs(300);
        for (k, n) in [1, 10, 100, 300].into_iter().enumerate() {
            batched.batch(n, k as u64);
            unbatched.unbatched_batch(n, k as u64);
        }
        assert_eq!(batched.checksum(), unbatched.checksum());
    }

    #[test]
    fn the_fan_out_shape_agrees_with_its_baseline() {
        let mut fan_out = FanOut::new();
        let mut base = FanOutBaseline::new();
        for x in 0..500 {
            fan_out.send(x);
            base.send(x);
        }
        assert_eq!(fan_out.sum(), base.sum());
        assert_eq!(fan_out.sum(), LISTENERS as u64 * (0..500).sum::<u64>());
    }

    const BESIDE: [Beside; 3] = [Beside::Nothing, Beside::Frame, Beside::TickingFrame];

    #[test]
    fn the_ui_shape_agrees_with_its_baseline() {
        for beside in BESIDE {
            let mut ui = Ui::new(beside);
            let mut base = UiBaseline::new();
            ui.tick(1);
            base.tick(1);
            assert_eq!(ui.value(), base.value(), "a tick before any screen");
            let mut t = 1;
            for x in 0..30 {
                ui.show(x);
                base.show(x);
                assert_eq!(ui.value(), base.value(), "show {x} beside {beside:?}");
                for _ in 0..x % 4 {
                    t += 1;
                    ui.tick(t);
                    base.tick(t);
                    assert_eq!(ui.value(), base.value(), "tick {t} beside {beside:?}");
                }
            }
        }
    }

    /// A replaced screen is garbage: once one screen is up, a collection
    /// after any number of screen changes leaves the graph that size.
    #[test]
    fn the_ui_shape_keeps_only_its_current_screen() {
        for beside in BESIDE {
            let mut ui = Ui::new(beside);
            ui.graph
                .set_collection_policy(portia::CollectionPolicy::Manual);
            ui.show(0);
            ui.graph.collect_garbage();
            let one_screen = ui.graph.live_nodes();
            for x in 1..=10 {
                ui.show(x);
                ui.tick(x);
            }
            assert_eq!(
                ui.graph.live_nodes(),
                one_screen + 10 * SCREEN_NODES,
                "nothing is collected under the manual policy, beside {beside:?}"
            );
            ui.graph.collect_garbage();
            assert_eq!(ui.graph.live_nodes(), one_screen, "beside {beside:?}");
        }
    }

    /// Under the automatic policy, collection runs while the shape runs: a
    /// thousand screen changes make a hundred thousand nodes, and the live
    /// count stays within a small multiple of one screen's graph. Without
    /// this, a change that made screens leak, or the policy stop
    /// collecting, would leave the shape's benchmarks measuring no
    /// collection at all.
    #[test]
    fn the_automatic_policy_collects_the_ui_shapes_screens() {
        for beside in BESIDE {
            let mut ui = Ui::new(beside);
            ui.show(0);
            let one_screen = ui.graph.live_nodes();
            let mut most = 0;
            for x in 1..1000 {
                ui.show(x);
                most = most.max(ui.graph.live_nodes());
            }
            assert!(
                most < 3 * one_screen,
                "{most} live at most, against {one_screen} with one screen, beside {beside:?}"
            );
        }
    }

    /// Beside a ticking frame, every tick is one of the frame shape's
    /// frames too, so the frame's checksum follows the frame baseline's;
    /// beside a quiet one it stays zero. Without this, a frame that
    /// stopped firing would leave the ticking variant measuring a quiet
    /// frame.
    #[test]
    fn a_ticking_frame_fires_with_every_tick() {
        let mut ticking = Ui::new(Beside::TickingFrame);
        let mut quiet = Ui::new(Beside::Frame);
        let mut base = FrameBaseline::new();
        let mut t = 0;
        for x in 0..5 {
            ticking.show(x);
            quiet.show(x);
            for _ in 0..2 {
                t += 1;
                ticking.tick(t);
                quiet.tick(t);
                base.frame(t);
                assert_eq!(ticking.frame_checksum(), base.checksum(), "tick {t}");
                assert_eq!(ticking.value(), quiet.value(), "tick {t}");
            }
        }
        assert_ne!(base.checksum(), 0);
        assert_eq!(quiet.frame_checksum(), 0);
    }
}
