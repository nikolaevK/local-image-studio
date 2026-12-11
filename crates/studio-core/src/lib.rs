//! Core logic for Local Studio. Nothing in here depends on Tauri, so it can be
//! tested headless (see tests/) and reused by a CLI or a different shell.

pub mod engine;
pub mod imageops;
pub mod mcp;
pub mod models;
pub mod params;
pub mod remote;
pub mod store;
pub mod studio;

pub use studio::{Config, Event, GenerateRequest, JobState, JobStatus, Reshaped, Status, Studio};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Param(#[from] params::ParamError),
    #[error("database: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("image: {0}")]
    Image(#[from] image::ImageError),
    #[error("engine: {0}")]
    Engine(String),
    #[error("cancelled")]
    Cancelled,
    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, Error>;
