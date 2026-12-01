//! Shared by the integration tests that run the binary.

use std::process::Command;

/// Remove the caller's color variables, `GITHUB_ACTIONS` and locale from `command`, which
/// change how output looks and what language it is in. A test that wants one sets it again.
pub(crate) fn clean_env(command: &mut Command) -> &mut Command {
    for var in [
        "NO_COLOR",
        "FORCE_COLOR",
        "CLICOLOR",
        "CLICOLOR_FORCE",
        "TERM",
        "GITHUB_ACTIONS",
        "LC_ALL",
        "LC_MESSAGES",
        "LANG",
    ] {
        command.env_remove(var);
    }
    command
}
