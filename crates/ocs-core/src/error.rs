use thiserror::Error;

use crate::protocol::Sense;

#[derive(Debug, Error)]
pub enum Error {
    #[error("no supported Nikon scanner found")]
    NoDevice,
    #[error("USB error: {0}")]
    Usb(String),
    #[error("USB transfer timed out")]
    Timeout,
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("scanner reported an error (sense {0})")]
    Sense(Sense),
    #[error("no film / holder inserted")]
    NoDocument,
    #[error("scanner stayed busy too long")]
    BusyTimeout,
    #[error("unsupported device: {0}")]
    Unsupported(String),
    #[error("invalid parameter: {0}")]
    InvalidParameter(String),
    #[error("operation cancelled")]
    Cancelled,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("image encoding error: {0}")]
    Image(String),
}

pub type Result<T> = std::result::Result<T, Error>;
