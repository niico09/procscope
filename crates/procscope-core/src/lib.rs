//! Core library for procscope: `/proc` sampling, process tree discovery, GPU
//! collection, storage, anomaly detection and diff statistics.

// `stats` and `store` are declared up front as documented stubs so later
// phases can implement them without touching this file. `anomaly` implements
// the deterministic anomaly engine.
pub mod anomaly;
pub mod gpu;
pub mod model;
pub mod procfs;
pub mod stats;
pub mod store;
pub mod tree;
