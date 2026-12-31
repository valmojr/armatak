//! KLV metadata for the UAV video: MISB ST 0601 encoding, MPEG-TS carriage
//! with synchronous KLV (MISB ST 1402) and an SRT caller to publish it.
//!
//! `frame` holds what the game measured for one frame, `publish` is the
//! publisher's KLV path (used by `r2t_stream`), and `experiment.rs` (an
//! ignored test) drives the same pieces with a synthetic source.

pub(crate) mod flv;
pub(crate) mod frame;
pub(crate) mod mpegts;
pub(crate) mod publish;
pub(crate) mod srt;
pub(crate) mod st0601;

#[cfg(test)]
pub(crate) mod experiment;
