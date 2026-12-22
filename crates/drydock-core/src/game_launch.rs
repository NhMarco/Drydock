//! Commands for local game executables. Steam-managed games still use Steam's launch URI.
use std::io;
use std::path::Path;
use std::process::Command;

/// Windows executables on Linux run through Wine, with a persistent prefix per game.
/// `wine` may be a command on PATH or an absolute executable path; it is never shell text.
pub fn game_command(executable: &Path, app_id: u32, wine: &str, prefix_root: &Path) -> io::Result<Command> {
    command_for(executable, app_id, wine, prefix_root, cfg!(target_os = "linux"))
}

fn command_for(
    executable: &Path,
    app_id: u32,
    wine: &str,
    prefix_root: &Path,
    linux: bool,
) -> io::Result<Command> {
    let executable = std::path::absolute(executable)?;
    let metadata = executable
        .metadata()
        .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", executable.display())))?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Not a game executable: {}", executable.display()),
        ));
    }
    let windows_exe = executable
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"));
    let mut command = if linux && windows_exe {
        let prefix = std::path::absolute(prefix_root)?.join(app_id.to_string());
        std::fs::create_dir_all(&prefix)?;
        let mut command = Command::new(if wine.trim().is_empty() {
            "wine"
        } else {
            wine.trim()
        });
        command.arg(&executable).env("WINEPREFIX", prefix);
        command
    } else {
        Command::new(&executable)
    };
    if let Some(parent) = executable.parent() {
        command.current_dir(parent);
    }
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_game_is_rejected_before_starting_wine_or_creating_a_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("Missing.exe");
        let error = command_for(&exe, 42, "wine", dir.path(), true).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(error.to_string().contains("Missing.exe"));
        assert!(!dir.path().join("42").exists());
    }

    #[test]
    fn linux_windows_launch_uses_wine_with_a_stable_game_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("Game folder").join("Game.EXE");
        std::fs::create_dir(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, []).unwrap();
        let runner = dir.path().join("Wine builds").join("wine");
        let prefixes = dir.path().join("prefixes");
        let command = command_for(&exe, 42, runner.to_str().unwrap(), &prefixes, true).unwrap();
        assert_eq!(command.get_program(), runner.as_os_str());
        assert_eq!(command.get_args().collect::<Vec<_>>(), vec![exe.as_os_str()]);
        assert_eq!(command.get_current_dir(), exe.parent());
        let prefix = prefixes.join("42");
        assert!(
            command
                .get_envs()
                .any(|(key, value)| key == "WINEPREFIX" && value == Some(prefix.as_os_str()))
        );
        assert!(prefix.is_dir());
        let default = command_for(&exe, 42, "", &prefixes, true).unwrap();
        assert_eq!(default.get_program(), "wine");
    }

    #[test]
    fn native_and_windows_host_launches_remain_direct() {
        let dir = tempfile::tempdir().unwrap();
        for (name, linux) in [("native-game", true), ("Game.exe", false)] {
            let exe = dir.path().join(name);
            std::fs::write(&exe, []).unwrap();
            let command = command_for(&exe, 42, "wine", dir.path(), linux).unwrap();
            assert_eq!(command.get_program(), exe.as_os_str());
            assert_eq!(command.get_args().count(), 0);
            assert_eq!(command.get_envs().count(), 0);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_launch_dispatches_to_the_configured_runtime() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let game_dir = dir.path().join("Game folder");
        std::fs::create_dir(&game_dir).unwrap();
        let exe = game_dir.join("Game.exe");
        std::fs::write(&exe, []).unwrap();
        let runner = dir.path().join("test-wine");
        std::fs::write(
            &runner,
            b"#!/bin/sh\nprintf '%s\\n' \"$WINEPREFIX\" \"$1\" \"$PWD\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&runner, std::fs::Permissions::from_mode(0o700)).unwrap();
        let prefixes = dir.path().join("prefixes");
        let output = game_command(&exe, 42, runner.to_str().unwrap(), &prefixes)
            .unwrap()
            .output()
            .unwrap();
        assert!(output.status.success());
        let lines: Vec<_> = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            lines,
            vec![
                prefixes.join("42").display().to_string(),
                exe.display().to_string(),
                game_dir.display().to_string()
            ]
        );
    }
}
