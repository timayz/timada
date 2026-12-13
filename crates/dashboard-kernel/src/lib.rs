//! What the dashboard's pages, sagas and workers all reach for, in a crate
//! below them (#893): the configuration, the store's file and the cluster
//! over it, what tells an open page of a change, who the request is, the
//! keys things are sealed with.
//!
//! It holds what several areas share and nothing that is one area's own.
//! The crates that come out of the dashboard depend on it and not on each
//! other, so they compile side by side; the dashboard puts them together.
//! Which read models the store holds is the dashboard's to list
//! ([`db::Schema`]), as are the pages: nothing here names either.

pub mod auth;
pub mod cluster;
pub mod config;
pub mod db;
pub mod disk;
pub mod ecb;
pub mod key_vault;
pub mod keywords;
pub mod live;
pub mod net;
pub mod peers;
pub mod rate_limit;
pub mod reads;
pub mod saga_fault;
pub mod seal;
pub mod workers;
