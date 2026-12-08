//! The live aisstream.io client now lives in radar-core (feature
//! `aisstream`), shared with radar-server. Re-exported here so the sim's
//! module layout is unchanged.

pub use radar_core::aisstream::AisStreamSource;
