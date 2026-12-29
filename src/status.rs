//! The `status` vocabulary for diagnostic lifecycle state.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Open,
    Resolved,
    Suppressed,
}

impl Status {
    /// The complete vocabulary, in schema order.
    pub const ALL: [Status; 3] = [Status::Open, Status::Resolved, Status::Suppressed];

    pub fn as_str(self) -> &'static str {
        match self {
            Status::Open => "open",
            Status::Resolved => "resolved",
            Status::Suppressed => "suppressed",
        }
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Status {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "open" => Ok(Status::Open),
            "resolved" => Ok(Status::Resolved),
            "suppressed" => Ok(Status::Suppressed),
            other => Err(format!("unknown status: {other}")),
        }
    }
}
