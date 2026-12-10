//! Native GKE microVM sandboxes alongside Google inference.
mod backend;
mod gke;

pub use backend::{capabilities, computer_offerings};
pub use gke::GkeConfig;
