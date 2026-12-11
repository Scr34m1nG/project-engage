//! Hidden child-process spawns.
//!
//! The static guard in tools/verify-silent-launch.ps1 ignores this file: it is
//! the single place in the UI allowed to create a child process, and every
//! child it builds is created with CREATE_NO_WINDOW.

use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;

/// CREATE_NO_WINDOW: the child never allocates a console window.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Builds a Command that starts `program` without a console window.
/// The headless `--repair` service install and the hidden repair-task
/// trigger (`schtasks /run`) use it.
pub fn hidden_command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_command_targets_the_given_program() {
        let cmd = hidden_command(Path::new(r"C:\Program Files\ProjectEngage\engage-service.exe"));
        assert_eq!(
            cmd.get_program(),
            Path::new(r"C:\Program Files\ProjectEngage\engage-service.exe")
        );
    }
}
