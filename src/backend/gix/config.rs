//! Command-scope configuration delivered by Git to external subcommands.
use crate::error::{GitLsError, Result};
use gix::bstr::BString;

pub(super) fn command_config() -> Result<Vec<BString>> {
    std::env::var_os("GIT_CONFIG_PARAMETERS").map_or_else(
        || Ok(Vec::new()),
        |value| parse_parameters(value.as_encoded_bytes()),
    )
}

fn malformed() -> GitLsError {
    GitLsError::git_command(
        "read command configuration",
        "malformed GIT_CONFIG_PARAMETERS",
    )
}

fn quoted(input: &mut &[u8], output: &mut Vec<u8>) -> Result<()> {
    *input = input.strip_prefix(b"'").ok_or_else(malformed)?;
    loop {
        let end = input
            .iter()
            .position(|byte| *byte == b'\'')
            .ok_or_else(malformed)?;
        output.extend_from_slice(&input[..end]);
        *input = &input[end + 1..];
        let Some(escaped) = input.strip_prefix(b"\\") else {
            return Ok(());
        };
        let (byte, rest) = escaped.split_first().ok_or_else(malformed)?;
        if !matches!(byte, b'\'' | b'!') {
            return Err(malformed());
        }
        output.push(*byte);
        *input = rest.strip_prefix(b"'").ok_or_else(malformed)?;
    }
}

fn parse_parameters(mut input: &[u8]) -> Result<Vec<BString>> {
    let mut overrides = Vec::new();
    loop {
        input = input.trim_ascii_start();
        if input.is_empty() {
            return Ok(overrides);
        }
        let mut assignment = Vec::new();
        quoted(&mut input, &mut assignment)?;
        if let Some(value) = input.strip_prefix(b"=") {
            input = value;
            if input.starts_with(b"'") {
                assignment.push(b'=');
                quoted(&mut input, &mut assignment)?;
            }
        }
        if input
            .first()
            .is_some_and(|byte| !byte.is_ascii_whitespace())
        {
            return Err(malformed());
        }
        overrides.push(assignment.into());
    }
}
