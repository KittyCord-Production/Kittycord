//! Every plugin's own tests, each a module named after its plugin, with `_`
//! for `-`.
//!
//! They need `SUNBIRD_STAND_IN`, `SUNBIRD_EVENTS` and `SUNBIRD_PLUGINS`, as
//! [`plugin_harness::Paths::from_env`] reads them, which
//! `scripts/test-plugins.nu` sets up.

mod message_latency;
mod quick_delete;
mod read_all;
mod show_timeout_duration;
mod unsuppress_embeds;
