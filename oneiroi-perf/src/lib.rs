//! Finds what slows a frame down, in captures of the Radeon GPU Profiler.
//!
//! [`oneiroi_rgp`] decodes a capture and has no opinions. Here it becomes
//! a [`record`]: flat tables which can be saved, without the waves and the
//! machine code. The [`rules`] only read records and make findings, ranked
//! by the time a fix could save at most, and say what they could not
//! check. [`report`] writes them as Markdown.
//!
//! A [`run`] puts several captures and the timestamps of the benchmark
//! itself ([`times`]) together, which [`drive`] takes unattended. Two of
//! them are compared by [`compare`]. [`check`] does all of it for a branch
//! and what it is based on, and keeps the times in [`history`].

pub mod build;
pub mod check;
pub mod compare;
pub mod drive;
pub mod history;
pub mod record;
pub mod report;
pub mod rules;
pub mod run;
pub mod times;

#[cfg(test)]
mod tests;
