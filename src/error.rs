//! Validation error types.

use serde::{Deserialize, Serialize};
use std::fmt;

/// One validation problem: a JSON Pointer into the validated input and the
/// schema keyword that failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationError {
    pub pointer: String,
    pub keyword: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub message: Option<String>,
}

impl ValidationError {
    pub fn new(pointer: impl Into<String>, keyword: impl Into<String>) -> Self {
        Self {
            pointer: pointer.into(),
            keyword: keyword.into(),
            message: None,
        }
    }

    pub fn with_message(mut self, message: impl Into<String>) -> Self {
        self.message = Some(message.into());
        self
    }
}

impl fmt::Display for ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pointer = if self.pointer.is_empty() {
            "/"
        } else {
            self.pointer.as_str()
        };
        write!(f, "{} [{}]", pointer, self.keyword)
    }
}

/// Aggregate validation failure carrying every violation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationErrors(pub Vec<ValidationError>);

impl ValidationErrors {
    pub fn violations(&self) -> &[ValidationError] {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Display for ValidationErrors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Precono validation failed: ")?;
        for (index, violation) in self.0.iter().enumerate() {
            if index > 0 {
                write!(f, ", ")?;
            }
            write!(f, "{violation}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ValidationErrors {}

impl From<Vec<ValidationError>> for ValidationErrors {
    fn from(errors: Vec<ValidationError>) -> Self {
        Self(errors)
    }
}

/// Parse a JSON document into a `serde_json::Value`, reporting syntax errors
/// as a validation error with keyword `json`.
pub fn parse_json(input: &str) -> Result<serde_json::Value, ValidationErrors> {
    serde_json::from_str(input).map_err(|error| {
        ValidationErrors(vec![
            ValidationError::new("", "json").with_message(error.to_string())
        ])
    })
}
