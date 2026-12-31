use wayland_client::backend::WaylandError;
use wayland_client::globals::{BindError, GlobalError};
use wayland_client::{ConnectError, DispatchError};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Connect(#[from] ConnectError),
    #[error(transparent)]
    Globals(#[from] GlobalError),
    #[error("The compositor lacks a protocol that the window needs: {0}")]
    Protocol(#[from] BindError),
    #[error(transparent)]
    Dispatch(#[from] DispatchError),
    #[error(transparent)]
    Wayland(#[from] WaylandError),
    #[error("XDG_RUNTIME_DIR is not set")]
    NoRuntimeDirectory,
    #[error("/proc cannot be read")]
    NoFigures,
    #[error("Unknown option {0}. Try --help")]
    Option(String),
}

pub type Result<T> = std::result::Result<T, Error>;
