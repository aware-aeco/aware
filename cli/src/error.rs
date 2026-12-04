//! AWARE CLI error type and exit-code mapping.
//!
//! Exit codes match the table in `10-core/cli-spec.md`.

use thiserror::Error;

/// Heap-owned correlation fields keep the global error enum compact without
/// changing the structured JSON representation.
#[derive(Debug, Clone)]
pub(crate) struct AgentErrorDetails(pub std::collections::BTreeMap<String, String>);

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StructuredAgentError {
    pub code: String,
    pub phase: String,
    pub retryable: bool,
    pub message: String,
    pub diagnostic_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_code: Option<String>,
    /// Optional bounded, non-secret correlation data for a failed operation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<std::collections::BTreeMap<String, String>>,
}

#[derive(Debug, Error)]
pub enum AwareError {
    #[error("not yet implemented: {0} (see cli-roadmap.md for phasing)")]
    NotYetImplemented(&'static str),

    #[error("validation failed: {0}")]
    Validation(String),

    #[error("validation failed: [E_AGENT_STORE_INVALID] the stored package {} does not verify: {}", .0.root.display(), .0.reason)]
    StoreInvalid(Box<crate::agent_store::InvalidPackage>),

    #[error("the repaired agent store package is ready for an install retry")]
    StoreRepairRestart,

    #[error("network error: {0}")]
    Network(String),

    #[error(
        "agent error {code} ({phase}, retryable={retryable}, diagnostic-id={diagnostic_id}): {message}"
    )]
    AgentStructured {
        code: Box<str>,
        phase: Box<str>,
        retryable: bool,
        message: Box<str>,
        diagnostic_id: Box<str>,
        provider_code: Option<Box<str>>,
        details: Option<Box<AgentErrorDetails>>,
    },

    #[error("permission denied: {0}")]
    PermissionDenied(String),

    #[error("auth expired — run: aware connect {0} --refresh")]
    AuthExpired(String),

    #[error("agent or app not found: {0}")]
    NotFound(String),

    #[error("conflict: {0}")]
    Conflict(String),

    /// A terminal operation replays the original CLI status and message.
    #[error("{message}")]
    Recorded {
        code: String,
        message: String,
        exit_code: i32,
    },

    #[error("io: {0}")]
    Io(#[from] std::io::Error),

    #[error("yaml: {0}")]
    Yaml(#[from] serde_yaml::Error),

    #[error("json: {0}")]
    Json(#[from] serde_json::Error),

    #[error("internal: {0}")]
    Internal(String),
}

impl AwareError {
    /// Return the bounded machine-readable agent failure carried across a bridge boundary.
    pub fn structured_agent_error(&self) -> Option<StructuredAgentError> {
        match self {
            Self::AgentStructured {
                code,
                phase,
                retryable,
                message,
                diagnostic_id,
                provider_code,
                details,
            } => Some(StructuredAgentError {
                code: code.to_string(),
                phase: phase.to_string(),
                retryable: *retryable,
                message: message.to_string(),
                diagnostic_id: diagnostic_id.to_string(),
                provider_code: provider_code.as_deref().map(str::to_owned),
                details: details.as_deref().map(|value| value.0.clone()),
            }),
            _ => None,
        }
    }

    /// Render a command-line failure without dropping safe structured
    /// reconciliation fields. Ordinary error text remains unchanged; only an
    /// error carrying details gains a compact JSON suffix.
    pub fn cli_message(&self) -> String {
        let Some(structured) = self.structured_agent_error() else {
            return self.to_string();
        };
        let Some(details) = structured.details else {
            return self.to_string();
        };
        match serde_json::to_string(&details) {
            Ok(details) => format!("{self}; details={details}"),
            Err(_) => self.to_string(),
        }
    }

    /// Exit code per `cli-spec.md` § Exit codes.
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::NotYetImplemented(_) => 1,
            Self::Validation(_) | Self::StoreInvalid(_) => 3,
            // A command-policy refusal is a permission refusal on every path,
            // carried structured so a run record keeps its code and rule.
            Self::AgentStructured { code, .. }
                if code.as_ref() == crate::command_policy::DENIED_CODE =>
            {
                5
            }
            Self::Network(_) | Self::AgentStructured { .. } => 4,
            Self::PermissionDenied(_) => 5,
            Self::AuthExpired(_) => 6,
            Self::NotFound(_) => 7,
            Self::Conflict(_) => 8,
            Self::Recorded { exit_code, .. } => *exit_code,
            Self::Io(_)
            | Self::Yaml(_)
            | Self::Json(_)
            | Self::Internal(_)
            | Self::StoreRepairRestart => 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structured_error_details_are_optional_and_backward_compatible() {
        let legacy =
            r#"{"code":"x","phase":"dispatch","retryable":false,"message":"m","diagnosticId":"d"}"#;
        let parsed: StructuredAgentError = serde_json::from_str(legacy).unwrap();
        assert!(parsed.details.is_none());

        let mut details = std::collections::BTreeMap::new();
        details.insert("attemptId".into(), "rfi-001-mail-v1".into());
        details.insert("rfcMessageId".into(), "<rfi-001@example.invalid>".into());
        let value = serde_json::to_value(StructuredAgentError {
            code: "gmail.send.outcome-unknown".into(),
            phase: "dispatch".into(),
            retryable: false,
            message: "Send outcome is unknown; reconcile before retrying.".into(),
            diagnostic_id: "rfi-001-mail-v1".into(),
            provider_code: Some("xeorvt-timeout".into()),
            details: Some(details),
        })
        .unwrap();
        assert_eq!(value["details"]["attemptId"], "rfi-001-mail-v1");
        assert_eq!(
            value["details"]["rfcMessageId"],
            "<rfi-001@example.invalid>"
        );
        assert_eq!(value["providerCode"], "xeorvt-timeout");
    }

    #[test]
    fn cli_message_includes_reconciliation_identifiers() {
        let details = std::collections::BTreeMap::from([
            ("attemptId".into(), "rfi-001-mail-v1".into()),
            ("rfcMessageId".into(), "<rfi-001@example.invalid>".into()),
        ]);
        let error = AwareError::AgentStructured {
            code: "gmail.send.outcome-unknown".into(),
            phase: "dispatch".into(),
            retryable: false,
            message: "reconcile before retrying".into(),
            diagnostic_id: "gmail-attempt".into(),
            provider_code: None,
            details: Some(Box::new(AgentErrorDetails(details))),
        };

        let rendered = error.cli_message();
        assert!(rendered.contains("\"attemptId\":\"rfi-001-mail-v1\""));
        assert!(rendered.contains("\"rfcMessageId\":\"<rfi-001@example.invalid>\""));
    }
}
