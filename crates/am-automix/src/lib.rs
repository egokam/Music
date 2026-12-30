//! AutoMix: the passage from a song to the next one as a DJ would do it.
//!
//! * [`plan`] chooses it from how the two songs are built: where in each of
//!   them, for how many bars and in which way, or a fade when they have no
//!   beat to follow;
//! * [`moves`] is what the hands do in each kind of mix, on the [`knobs`] of
//!   the two songs;
//! * [`render`] makes the sound, with [`stretch`] leading both songs from the
//!   tempo and the key of the current one to those of the next.
//!
//! Everything is done before it is heard, so nothing here has to keep up with
//! the output device.

pub mod knobs;
mod moves;
pub mod plan;
pub mod render;
mod room;
pub mod song;
pub mod stretch;

pub use knobs::{Knobs, Lane};
pub use plan::{plan, Length, Mix, Request, Style};
pub use render::{render, Rendered, Score};
pub use song::{Cut, Pcm, Piece};
pub use stretch::Path;
