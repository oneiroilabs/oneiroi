//! Finds what slows a frame down, in captures of the Radeon GPU Profiler.
//!
//! [`oneiroi_rgp`] decodes a capture and has no opinions. Here it becomes
//! a [`record`]: flat tables which can be saved, without the waves and the
//! machine code. The [`rules`] only read records and make findings, ranked
//! by the time a fix could save at most, and say what they could not
//! check. [`report`] writes them as Markdown.

pub mod record;
pub mod report;
pub mod rules;

#[cfg(test)]
mod tests;
