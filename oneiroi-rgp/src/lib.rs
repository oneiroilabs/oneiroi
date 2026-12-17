//! Reads Radeon GPU Profiler captures (`.rgp`) without RGP: how long each
//! event (dispatch, draw, copy) ran on the GPU, under which debug labels
//! (wgpu's passes), and how busy the GPU was.
//!
//! Captures of RGP 2.x are RDF files ([`rdf`]). Their thread traces
//! ([`sqtt`]) hold the driver's markers ([`marker`]) and the start and end
//! of every wave, which [`capture`] puts together.
//!
//! Each event's pipeline ([`pipeline`]) gives its registers, LDS, scratch
//! and occupancy per stage. Where the capture traced instructions, the
//! traced unit's waves are walked through their code ([`isa`]) to find
//! the instructions they waited on most.
//!
//! Captures taken with counters ([`counters`]) carry RGP's cache hit
//! rates and memory traffic, sampled every few µs, which are summed over
//! each region.

pub mod capture;
pub mod counters;
pub mod isa;
pub mod marker;
pub mod pipeline;
pub mod rdf;
pub mod report;
pub mod sqtt;

#[cfg(test)]
mod tests;
