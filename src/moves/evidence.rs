//! What the old database held at the switch, as stored in the journal: a digest, never a value.

use serde::{Deserialize, Serialize};

use super::MoveOptions;
use super::error::{MoveError, MoveResult};
use crate::pool::ConnectionEngine;
use crate::transfer::run::{Choices, Digests};
use crate::transfer::verify::seal;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Evidence {
    /// The engine the digest was made for.
    to: String,
    skip: Vec<String>,
    zero_dates_as_null: bool,
    pub(super) rows: u64,
    pub(super) seal: String,
}

impl Evidence {
    pub(super) fn of(digests: &Digests, options: &MoveOptions, to: ConnectionEngine) -> Self {
        Self {
            to: to.as_str().to_owned(),
            skip: options.skip_tables.clone(),
            zero_dates_as_null: options.zero_dates_as_null,
            rows: digests.values().map(|digest| digest.rows).sum(),
            seal: seal(digests),
        }
    }

    pub(super) fn choices(&self) -> Choices {
        MoveOptions {
            skip_tables: self.skip.clone(),
            zero_dates_as_null: self.zero_dates_as_null,
            ..MoveOptions::default()
        }
        .choices()
    }

    pub(super) fn route_to(&self) -> MoveResult<ConnectionEngine> {
        self.to.parse().map_err(|_| unreadable())
    }

    pub(super) fn to_text(&self) -> MoveResult<String> {
        serde_json::to_string(self).map_err(|_| unreadable())
    }

    pub(super) fn from_text(text: &str) -> MoveResult<Self> {
        serde_json::from_str(text).map_err(|_| unreadable())
    }
}

fn unreadable() -> MoveError {
    MoveError::failed("the journal's record of the old database's content cannot be used")
}
