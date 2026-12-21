//! Core library for procscope: `/proc` sampling, process tree discovery, GPU
//! collection, storage, anomaly detection and diff statistics.

pub mod anomaly;
pub mod gpu;
pub mod model;
pub mod procfs;
pub mod stats;
pub mod store;
pub mod tree;
