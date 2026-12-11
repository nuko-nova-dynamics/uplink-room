//! What a terminal runs on each system: the shell, how a command line is quoted for it, and the
//! folder it starts in.

use std::env;
use std::path::{Path, PathBuf};

use base64::Engine;

/// How a terminal starts: the program, its arguments, and the name the room shows for it.
pub struct Shell {
    pub file: String,
    pub args: Vec<String>,
    pub label: String,
}

/// The program a terminal runs. With a command, a shell runs that one command (`/bin/sh -c` on
/// macOS and Linux). Without one, it's the person's own interactive shell (`$SHELL`, or
/// PowerShell on Windows).
///
/// `user_shell` is for a command the room asked a plain shell to run (`runs.start` with harness
/// `shell` and a command): it runs in the person's own shell as a login and interactive one
/// (`$SHELL -l -i -c`), so it finds what their startup files put on PATH (fnm, nvm, asdf), as if
/// typed into their terminal. A bridge started by the desktop app has a GUI app's short PATH.
pub fn terminal_shell(command: Option<&str>, user_shell: bool) -> Shell {
    if cfg!(windows) {
        return windows_terminal_shell(command);
    }
    let shell = env::var("SHELL").ok().filter(|shell| !shell.is_empty());
    if let Some(command) = command.filter(|_| user_shell) {
        let file = shell
            .filter(|shell| Path::new(shell).is_absolute())
            .unwrap_or_else(|| "/bin/sh".into());
        return Shell {
            file,
            args: vec!["-l".into(), "-i".into(), "-c".into(), command.into()],
            label: command.into(),
        };
    }
    let label = command
        .map(Into::into)
        .or(shell)
        .unwrap_or_else(|| "/bin/sh".into());
    Shell {
        file: "/bin/sh".into(),
        args: vec!["-c".into(), label.clone()],
        label,
    }
}

#[derive(PartialEq)]
enum WindowsShell {
    Pwsh,
    PowerShell,
    Cmd,
}

fn windows_shell_kind(file: &str) -> WindowsShell {
    let name = file.rsplit(['\\', '/']).next().unwrap_or(file).to_lowercase();
    match name.strip_suffix(".exe").unwrap_or(&name) {
        "cmd" => WindowsShell::Cmd,
        "pwsh" => WindowsShell::Pwsh,
        _ => WindowsShell::PowerShell,
    }
}

/// The Windows shell: `UPLINK_BRIDGE_SHELL` if set, else PowerShell 7 (`pwsh`) when it's on PATH,
/// else Windows PowerShell, else cmd.
fn windows_shell() -> String {
    if let Some(chosen) = env::var("UPLINK_BRIDGE_SHELL").ok().filter(|s| !s.is_empty()) {
        return on_path(&chosen).unwrap_or(chosen);
    }
    if let Some(pwsh) = on_path("pwsh") {
        return pwsh;
    }
    let root = env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let powershell = Path::new(&root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    if powershell.is_file() {
        return powershell.to_string_lossy().into_owned();
    }
    env::var("ComSpec").unwrap_or_else(|_| format!(r"{root}\System32\cmd.exe"))
}

/// Finds a program on PATH the way this system does: on Windows a bare name also tries each
/// PATHEXT extension, elsewhere it must be an executable file by that very name. A name with a
/// folder is taken as given.
pub fn on_path(name: &str) -> Option<String> {
    if name.contains(['\\', '/']) {
        return runnable(Path::new(name)).then(|| name.into());
    }
    let path = env::var_os("PATH")?;
    if !cfg!(windows) {
        return on_unix_path(name, &path);
    }
    let extensions = env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    // A name with no extension isn't runnable on Windows; it needs one from PATHEXT.
    let bare = Path::new(name).extension().map(|_| "");
    for dir in env::split_paths(&path) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let listed = extensions.split(';').filter(|ext| !ext.is_empty());
        for extension in bare.into_iter().chain(listed) {
            let candidate = dir.join(format!("{name}{extension}"));
            if candidate.is_file() {
                return Some(candidate.to_string_lossy().into_owned());
            }
        }
    }
    None
}

/// A bare name on a Unix PATH: the first executable file by that very name.
fn on_unix_path(name: &str, path: &std::ffi::OsStr) -> Option<String> {
    env::split_paths(path)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(name))
        .find(|candidate| runnable(candidate))
        .map(|found| found.to_string_lossy().into_owned())
}

/// A file this process could run: on Unix it also needs an execute bit.
fn runnable(path: &Path) -> bool {
    let Ok(meta) = path.metadata() else { return false };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

fn windows_terminal_shell(command: Option<&str>) -> Shell {
    let file = windows_shell();
    let kind = windows_shell_kind(&file);
    let Some(command) = command else {
        let label = file.rsplit(['\\', '/']).next().unwrap_or(&file).to_owned();
        let args = if kind == WindowsShell::Cmd {
            vec![]
        } else {
            vec!["-NoLogo".into()]
        };
        return Shell { file, args, label };
    };
    if kind == WindowsShell::Cmd {
        let args = ["/d", "/s", "/c", command].map(Into::into).to_vec();
        return Shell {
            file,
            args,
            label: command.into(),
        };
    }
    // PowerShell reports only 0 or 1 for a script unless it exits with the native program's code.
    let script = format!(
        "{command}\n$uplinkOk = $?\nif ($LASTEXITCODE) {{ exit $LASTEXITCODE }}\nif (-not $uplinkOk) {{ exit 1 }}\n"
    );
    // -EncodedCommand takes UTF-16LE base64, so no quoting can be lost on the way to PowerShell.
    let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let encoded = base64::engine::general_purpose::STANDARD.encode(utf16);
    Shell {
        file,
        args: ["-NoLogo", "-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded]
            .map(Into::into)
            .to_vec(),
        label: command.into(),
    }
}

/// Joins words into one command line for the shell `terminal_shell` runs a command in.
pub fn quote_command(words: &[String]) -> String {
    if !cfg!(windows) {
        let quoted: Vec<String> = words
            .iter()
            .map(|word| format!("'{}'", word.replace('\'', r"'\''")))
            .collect();
        return quoted.join(" ");
    }
    let plain = |word: &str| {
        !word.is_empty()
            && word
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./\\-".contains(c))
    };
    let cmd = windows_shell_kind(&windows_shell()) == WindowsShell::Cmd;
    let quoted: Vec<String> = words
        .iter()
        .map(|word| match () {
            () if plain(word) => word.clone(),
            () if cmd => format!("\"{}\"", word.replace('"', "\"\"")),
            // Each of PowerShell's single quotes (the apostrophe and U+2018 to U+201B) stands for
            // itself when written twice (about_Quoting_Rules).
            () => format!(
                "'{}'",
                word.chars().fold(String::new(), |mut out, c| {
                    if matches!(c, '\'' | '\u{2018}'..='\u{201b}') {
                        out.push(c);
                    }
                    out.push(c);
                    out
                })
            ),
        })
        .collect();
    // PowerShell runs a quoted program name only with the call operator.
    match (quoted.first(), words.first()) {
        (Some(first), Some(word)) if !cmd && first != word => format!("& {}", quoted.join(" ")),
        _ => quoted.join(" "),
    }
}

/// A terminal's folder with a leading `~` as this machine's home: the room passes `cwd` as typed,
/// and no shell expands it before the terminal starts there.
pub fn expand_home(cwd: &str) -> PathBuf {
    let home = || env::home_dir().unwrap_or_default();
    if cwd == "~" {
        return home();
    }
    match cwd.strip_prefix("~/").or_else(|| cwd.strip_prefix("~\\")) {
        Some(rest) => home().join(rest),
        None => cwd.into(),
    }
}

#[cfg(all(test, unix))]
mod unix_path_tests {
    use std::os::unix::fs::PermissionsExt;

    use super::on_unix_path;

    #[test]
    fn a_bare_name_finds_the_first_executable_file_by_that_name() {
        let (first, second) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let plain = first.path().join("cua");
        std::fs::write(&plain, "not runnable").unwrap();
        let runnable = second.path().join("cua");
        std::fs::write(&runnable, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&runnable, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = std::env::join_paths([first.path(), second.path()]).unwrap();
        assert_eq!(on_unix_path("cua", &path), Some(runnable.to_string_lossy().into_owned()));
        assert_eq!(on_unix_path("cua.exe", &path), None);
    }
}
