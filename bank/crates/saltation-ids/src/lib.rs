//! Feature preparation, binary IDS classification, and alert correlation.
pub mod correlation;
pub mod features;
pub mod onnx;
mod onnx_graph;

pub use features::SecurityWindowInput;
pub use onnx::{Bundle, Score};
