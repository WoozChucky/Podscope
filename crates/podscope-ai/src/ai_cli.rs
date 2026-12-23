//! Explicit launcher for a user-selected AI CLI in Windows Terminal.
//!
//! The configured value is treated only as an executable path/name, never as
//! a shell command. No arguments are accepted or interpolated.

use anyhow::{anyhow, Context, Result};

fn validate_executable(value: &str) -> Result<&str> {
    let executable = value.trim();
    if executable.is_empty() {
        return Err(anyhow!("Enter an AI CLI executable name or path first."));
    }
    if executable
        .chars()
        .any(|ch| !ch.is_alphanumeric() && !matches!(ch, ' ' | '\\' | '/' | ':' | '.' | '_' | '-'))
    {
        return Err(anyhow!(
            "Use only letters, numbers, spaces, and path characters in the executable path."
        ));
    }
    Ok(executable)
}

/// Start the configured executable in a new Windows Terminal window.
/// The user must invoke this after confirming the executable in the UI.
pub fn launch_in_terminal(value: &str) -> Result<()> {
    let executable = validate_executable(value)?;

    #[cfg(windows)]
    {
        std::process::Command::new("wt.exe")
            .args([
                "--window",
                "new",
                "new-tab",
                "--title",
                "Podscope AI CLI",
                "--suppressApplicationTitle",
            ])
            .arg(executable)
            .spawn()
            .context("launching Windows Terminal; verify wt.exe is available on PATH")?;
        Ok(())
    }

    #[cfg(not(windows))]
    {
        let _ = executable;
        Err(anyhow!(
            "AI CLI launching is currently supported through Windows Terminal on Windows."
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::validate_executable;

    #[test]
    fn accepts_a_cli_name_or_path_without_parsing_arguments() {
        assert_eq!(validate_executable("  claude.exe  ").unwrap(), "claude.exe");
        assert_eq!(
            validate_executable(r"C:\Tools\Claude CLI\claude.exe").unwrap(),
            r"C:\Tools\Claude CLI\claude.exe"
        );
    }

    #[test]
    fn rejects_empty_or_command_separated_values() {
        assert!(validate_executable("  ").is_err());
        assert!(validate_executable("claude; whoami").is_err());
        assert!(validate_executable("claude\nwhoami").is_err());
    }
}
