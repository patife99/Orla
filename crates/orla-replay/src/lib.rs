//! Offline D3D12 frame-capture replay, per-draw timing, divergence analysis,
//! and pass experiments (extracted from `orla-gpu::replay`).
//!
//! Frame recording and wire serialization stay in `orla_gpu::replay`
//! (`record`, `wire`, `snap`, `gpu`, `pso`, `states`). This crate consumes
//! those captures to replay, inspect, diff, and experiment on them.

#![cfg(windows)]

pub mod edit;
pub mod play;

pub use orla_gpu::replay::{gpu, pso, record, snap, states, wire};
