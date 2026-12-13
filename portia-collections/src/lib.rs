//! An experiment: incremental collections as a library on top of Portia.
//!
//! A keyed collection is an ordinary cell holding a persistent map, and
//! nothing carries its patches through the graph. Each operator diffs the map's value
//! before the instant against its value after it, and since a version made
//! by editing the last one shares everything but the edited paths, the
//! diff costs what the edits did, not the size of the map. The patch is a
//! function of the two versions, so it can't disagree with them.
//!
//! [`keyed`] has the diff, the change stream every operator starts from,
//! the operators, and the listener I/O code uses. [`positional`] has
//! lists, where edits are recorded rather than diffed, and a sorted view of
//! a keyed collection, which is how a list view reads one. [`rank_map`]
//! is a persistent ordered map that knows each key's position, which backs
//! sorted views, and [`rank_vec`] is the same tree without keys, which
//! backs lists edited by position.
//!
//! Not API. It exists to find out whether the shape holds up.

pub mod keyed;
pub mod positional;
pub mod rank_map;
pub mod rank_vec;
