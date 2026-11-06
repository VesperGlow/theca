//! Revaro's modular monolith: one process and one shared platform.
//! Feature handlers are private to `modules`; `router` is the composition root.
#![forbid(unsafe_code)]

pub mod admin;
pub mod auth;
pub mod auth_routes;
pub mod cache;
pub mod config;
pub mod db;
pub mod delivery;
pub mod error;
pub mod file_access;
pub mod ids;
pub mod maintenance;
pub mod media_runtime;
pub mod memory;
pub mod middleware;
pub mod proxy;
pub mod query_cache;
pub mod router;
pub mod state;
pub mod storage;
pub mod system_routes;
pub mod transfer;
pub mod web;

pub use config::Config;
pub use error::ApiResult;

pub(crate) mod modules;
pub(crate) mod services;
