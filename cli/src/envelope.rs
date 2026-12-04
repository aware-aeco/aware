//! JSON envelope per cli-spec.md § Response envelope.
//!
//! `print_ok` is consumed by Tasks 9/12/13/14 (agent list, agent show, app
//! list, app show).  `EnvelopeError` and `meta_for` are consumed when
//! error-envelope output is added in v0.2.
use std::time::Instant;

use serde::Serialize;
use serde_json::Value;

use crate::error::AwareError;

#[derive(Serialize)]
pub struct Envelope<T: Serialize> {
    pub ok: bool,
    pub data: Option<T>,
    pub error: Option<EnvelopeError>,
    pub meta: Meta,
}

#[derive(Serialize)]
pub struct EnvelopeError {
    pub code: String,
    pub message: String,
    pub details: Value,
}

#[derive(Serialize)]
pub struct Meta {
    #[serde(rename = "cli-version")]
    pub cli_version: &'static str,
    pub command: String,
    #[serde(rename = "duration-ms")]
    pub duration_ms: u128,
}

pub fn meta_for(command: &str, started: Instant) -> Meta {
    Meta {
        cli_version: env!("CARGO_PKG_VERSION"),
        command: command.to_string(),
        duration_ms: started.elapsed().as_millis(),
    }
}

/// Print a successful envelope to stdout.
pub fn print_ok<T: Serialize>(command: &str, data: T, started: Instant) -> std::io::Result<()> {
    let env = Envelope {
        ok: true,
        data: Some(data),
        error: None,
        meta: meta_for(command, started),
    };
    let json = serde_json::to_string(&env).map_err(std::io::Error::other)?;
    println!("{json}");
    Ok(())
}

/// Print an `ok: false` envelope carrying `error` to stdout and exit with the
/// error's exit code, so a `--json` caller reads the failure — code included —
/// without parsing stderr. The human-readable line still goes to stderr.
pub fn exit_with_error(command: &str, code: &str, error: &AwareError, started: Instant) -> ! {
    let _ = print_error(command, code, &error.to_string(), Value::Null, started);
    eprintln!("error: {}", error.cli_message());
    std::process::exit(error.exit_code());
}

/// Print an error envelope without exiting, so callers can return the error
/// through dispatch and release their locks normally.
pub fn print_error(
    command: &str,
    code: &str,
    message: &str,
    details: Value,
    started: Instant,
) -> std::io::Result<()> {
    let env = Envelope::<()> {
        ok: false,
        data: None,
        error: Some(EnvelopeError {
            code: code.to_string(),
            message: message.to_string(),
            details,
        }),
        meta: meta_for(command, started),
    };
    use std::io::Write;
    let json = serde_json::to_string(&env).map_err(std::io::Error::other)?;
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{json}")?;
    stdout.flush()
}

pub fn code_in(error: &AwareError) -> Option<&str> {
    let message = match error {
        AwareError::Recorded { code, .. } => return Some(code),
        AwareError::StoreInvalid(_) => return Some("E_AGENT_STORE_INVALID"),
        AwareError::Validation(s)
        | AwareError::Conflict(s)
        | AwareError::NotFound(s)
        | AwareError::Internal(s) => s,
        _ => return None,
    };
    let code = message.strip_prefix('[')?.split_once(']')?.0;
    (code.starts_with("E_")
        && code
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'))
    .then_some(code)
}

// No unit tests here on purpose. The one that used to live at this spot
// (`ok_envelope_round_trips`) hand-built an `Envelope`, serialised it and read
// its own literals back — it never called `print_ok` or `meta_for`, so
// inverting `ok`, blanking the command in `meta_for` or dropping the
// `cli-version` / `duration-ms` renames all left it green. The envelope frame
// is now asserted end-to-end against the real binary in
// `tests/search_filters.rs::json_output_is_wrapped_in_the_spec_envelope`, which
// goes red on each of those.
