use arma_rs::{FromArma, FromArmaError};
use crate::utils::args::FromArmaArgs;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct LogPayload {
    pub status: String,
    pub message: String,
}

impl FromArma for LogPayload {
    fn from_arma(data: String) -> Result<LogPayload, FromArmaError> {
        let (status, message) = <(String, String)>::from_arma_args(data)?;
        Ok(Self { status, message })
    }
}
