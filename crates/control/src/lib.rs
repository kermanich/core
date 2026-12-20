//! The control logic of the core: what should be, how to get there, and what must never happen.
pub mod api;
pub mod builtin;
pub mod clock;
pub mod cloud;
pub mod compile;
pub mod courier;
pub mod db;
pub mod driver;
pub mod engines;
pub mod exchange;
pub mod gate;
pub mod health;
pub mod link;
pub mod loads;
pub mod look;
pub mod loss;
pub mod network;
pub mod nodes;
pub mod operations;
pub mod people;
pub mod plan;
pub mod promote;
pub mod pulls;
pub mod refs;
pub mod remote;
pub mod rollout;
pub mod runs;
pub mod scale;
pub mod sources;
pub mod sync;

#[cfg(test)]
mod tests;
pub mod traffic;
pub mod usage;
pub mod watch;
pub mod why;
pub mod world;
