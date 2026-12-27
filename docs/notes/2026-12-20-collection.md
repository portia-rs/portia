# 2026-12-20: What collection costs, and collecting only the young

We set out to see whether Immix's ideas apply to Portia's mark-sweep
collector. Before changing the collector we measured it. The benchmark
suite never collected, so we added shapes that do, then prototyped the
idea the numbers pointed at: collecting only the nodes made since the last
full collection.

## What collection costs

Measured on [`gc-probe`](https://github.com/portia-rs/portia/tree/gc-probe)
(e0e9301), whose `gc-probe` feature times each phase of every collection.

- **The shapes never collected.** None of them allocates after its build,
  so the suite measured no collection at all.
- **Garbage costs CPU, not just memory.** A dead screen stays in its
  sources' dependents until a collection frees it, so it runs on every
  tick. Beside 100k live nodes, the automatic policy waits for allocation
  to catch up with them, and a tick averaged 100,106 evaluations and
  commits where one live screen needs about 200. Collection's own share of
  the time was 0.6% there: it looks smallest exactly where the cost is
  largest. Collecting after every unit gets the tick down to 206, but each
  collection walks the whole arena, 3.4 ms a pause.
- **Collection costs what the arena's high-water mark costs.** The arena
  never shrinks, and all four passes walk every slot. After a peak of a
  million nodes, with 306 live, each collection takes 4.4 ms.
- **Holes slow transactions.** The frame shape built into the holes of an
  aged arena ran 2.5 times slower than built contiguously in the probe,
  and about 6 times in the bench below.
- **Freeing the boxes is about 30% of a churning collection**, at five
  allocations a node, but never freeing them made the whole run 25%
  slower, since malloc's reuse is warm. So moving node data out of boxes,
  the most Immix-like change, is the smallest win on offer.

## Benchmarks that collect

On `claude/eager-ptolemy-m34nih`, on top of #23:

- **The UI shape** (#25): screens a switch replaces, under the automatic
  policy, gated at 5%. Beside the frame it costs 297M instructions, most
  of them dead screens running until a collection frees them.
- **The frame built into an aged arena** (#26), by wall clock, against a
  fresh arena and one whose holes were filled first. The filled control
  swings from 1.4 to 5 times fresh between runs of the same binary, so the
  arena's placement isn't the whole gap; where the boxes sit in an aged
  heap is the likeliest rest.
- **A collection after the arena's high-water mark**, gated: 55.6k, 376.6k
  and 3.35M instructions at peaks of none, 10k and 100k nodes, about 33 a
  slot.

## Collecting only the young

On [`young-gc-prototype`](https://github.com/portia-rs/portia/tree/young-gc-prototype)
(4312840), not for merging. A minor collection marks from the roots made
since the last full collection and from a remembered set of old nodes, and
sweeps only the young.

It's cheap because edges point backward in time. `depends` refuses a token
younger than its node, and a new node links only to existing ones, so
dependencies and reach never run from old to young. Only a traced value
can: a cell's value or a scan's state. So the remembered set is the old
nodes that fired with a traced value, and switches that moved. A scan's
state changes in eval, not at commit, so remembering at commit would have
missed it.

A debug build marks the whole graph before each minor collection, and
panics if the minor frees a node the full mark reached. With a minor
collection after every unit, 516 tests pass and 10 fail, and the check
never fires. Eight of the ten fail under a full collection after every
unit too. The other two expect an undeclared capture of an old node to be
caught at once, and old garbage now waits for a full collection. Removing
the hook in `set_fired` makes the check fire.

| UI shape, instructions | automatic | young only |
|---|---|---|
| fresh | 38.67M | 40.65M (+5.1%) |
| fresh, ten ticks a screen | 121.59M | 127.11M (+4.5%) |
| beside the frame | 296.99M | 40.72M (7.3 times fewer) |
| beside the frame, ticking | 755.18M | 585.20M (22.5% fewer) |

The ticking frame is the remembered set's worst case: ten thousand old
nodes fire every tick. Remembering streams too, which can't name a young
node once their transaction ends, cost 646.79M there. The automatic policy
pays 0.3% to 3.7% for the prototype's branches, most on the smallest
shapes.

## Open questions

- **What collecting after every unit should mean.** It's how a missing
  `depends` declaration gets caught, and under minor collections it only
  catches young nodes.
- **When old garbage counts.** A full collection runs when the young
  survivors outgrow the old generation, at least 4,096 of them. Old
  garbage that keeps running doesn't count toward that.
- **A value changes only when its node fires.** The remembered set rests on
  it. A hand-written `Trace` over a `RefCell` that I/O code mutates breaks
  it, and a minor collection would free live nodes.
- The thresholds, 64 allocations and 4,096 survivors, are guesses, and
  none of this has been timed by wall clock.

## Deferred

A `Trace::NEEDS_TRACE` constant, false for types that can't hold a token,
would keep holds of `u64` out of the remembered set. Hard-coding `u64` that
way takes the ticking frame from 585.20M to 532.83M, and to about 510M with
the check inline in `set_fired`, though as written that cost the automatic
policy 2%. A wrong `false` would fail as a stale token far from its cause,
so a debug build should still trace and check it visits nothing. Adding it
later breaks no one, so it waits until the questions above are settled.
