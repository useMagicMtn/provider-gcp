//! Native GKE microVM sandboxes alongside Google inference.
mod backend;
mod gke;

pub use backend::capabilities;
pub use gke::GkeConfig;
