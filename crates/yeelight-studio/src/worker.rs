//! The background thread that owns the `Box<dyn LightBackend>`: receives
//! commands from the UI, runs them off the UI thread, polls state
//! (faster while disconnected), and reports results back with a repaint
//! request. Also runs discovery and provisioning jobs.
//!
//! Owner: `feat/ui`.
