//! Reads Radeon GPU Profiler captures (`.rgp`) without RGP: how long each
//! event (dispatch, draw, copy) ran on the GPU, under which debug labels
//! (wgpu's passes), and how busy the GPU was.
//!
//! Captures of RGP 2.x are RDF files ([`rdf`]). Their thread traces
//! ([`sqtt`]) hold the driver's markers ([`marker`]) and the start and end
//! of every wave, which [`capture`] puts together.

pub mod capture;
pub mod marker;
pub mod rdf;
pub mod report;
pub mod sqtt;

#[cfg(test)]
mod tests;
