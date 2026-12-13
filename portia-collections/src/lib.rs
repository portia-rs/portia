//! An experiment: incremental collections as a library on top of Portia.
//!
//! A keyed collection is an ordinary cell holding a persistent map. Nothing
//! carries patches through the graph. Each operator diffs the map's value
//! before the instant against its value after it, and since a version made
//! by editing the last one shares everything but the edited paths, the
//! diff costs what the edits did, not the size of the map. The patch is a
//! function of the two versions, so it can't disagree with them.
//!
//! [`keyed`] has the diff, the change stream every operator starts from,
//! and the listener I/O code uses.
//!
//! Not API. It exists to find out whether the shape holds up.

pub mod keyed;
