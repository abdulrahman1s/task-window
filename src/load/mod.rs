//! What the computer is busy with, and who is to blame.

mod blame;
mod sample;

#[cfg(test)]
pub use blame::Member;
pub use blame::{Kind, Program, group, is_compositor};
pub use sample::{ROWS, Sample, Sampler, stat};
