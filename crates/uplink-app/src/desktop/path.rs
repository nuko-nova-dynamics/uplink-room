//! Add to PATH (ADR 0042, apps/desktop/src/main/bridgeCli.ts): `uplink` and `uplink-bridge` in a
//! new terminal, run from the copies beside this app, and a way to take them off again.
//!
//! - macOS: a link in /usr/local/bin for each, made only where nothing is, and replacing only a
//!   link to another copy of Uplink Room, never anything else. The links that need an
//!   administrator share one prompt, which checks every link again before it makes any.
//! - Windows: the app's folder first in the user's PATH (HKCU), which covers both, with no
//!   administrator. Every other entry stays as written, `%VARS%` unexpanded.
//! - Linux: the .deb links both into /usr/bin when it installs (the app doesn't run as root), and
//!   the AppImage can't, since its path changes on every launch. The app says what to run instead.
//!
//! Removing takes away only what points at this app: its links, or its folder in the user's PATH.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::update::Os;

/// The commands the app carries beside its own executable.
pub const COMMANDS: [&str; 2] = ["uplink-bridge", "uplink"];

/// macOS: where the links go, as VS Code's "Install 'code' command in PATH" puts its own.
pub const LINK_DIR: &str = "/usr/local/bin";

/// What a new terminal runs for a command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// The copy beside this app.
    Ours,
    /// Nothing, and nothing is where the app would put it.
    Missing,
    /// Another copy of Uplink Room, or a link to a copy that is gone.
    Stale,
    /// Something else: someone's own install, or a file where the app would put its link.
    Other,
}

/// What Add to PATH does for a command, or why it can't.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    /// A link at `at`. `replaces`: the old link to another copy, as it reads, replaced only if it
    /// still reads the same.
    Link { at: PathBuf, replaces: Option<PathBuf> },
    /// The app's folder first in the user's PATH (Windows).
    UserPath,
    Cant(Cant),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cant {
    AppImage,
    /// The .deb links them when it installs: `manual` is the command that does it by hand.
    Package { manual: String },
    /// Another one comes earlier on PATH than where the app would put its own.
    Shadowed,
    /// The folder the app links into isn't on a new terminal's PATH.
    FolderNotOnPath,
    /// Something that isn't Uplink Room's is where the app would put its link.
    Occupied,
}

#[derive(Clone, Debug)]
pub struct Command {
    pub name: &'static str,
    /// The copy beside this app.
    pub launcher: PathBuf,
    pub state: State,
    /// What a new terminal finds, when it finds something.
    pub found: Option<PathBuf>,
    /// None when it's ours already.
    pub plan: Option<Plan>,
}

impl Command {
    /// What to tell the person about this command.
    pub fn describe(&self) -> String {
        let name = self.name;
        let Some(plan) = &self.plan else { return format!("{name} runs this app's copy.") };
        match plan {
            Plan::Cant(Cant::AppImage) => {
                format!("{name} can't go on PATH from an AppImage, since its path changes on every launch.")
            }
            Plan::Cant(Cant::Package { manual }) => format!("To put {name} on PATH, run: {manual}"),
            Plan::Cant(Cant::Shadowed) => match &self.found {
                Some(found) => format!("{name} runs {}, which comes first on PATH.", found.display()),
                None => format!("Another {name} comes first on PATH."),
            },
            Plan::Cant(Cant::FolderNotOnPath) => format!("{LINK_DIR} isn't on your terminal's PATH."),
            Plan::Cant(Cant::Occupied) => match &self.found {
                Some(found) => format!("{} isn't Uplink Room's, so the app leaves it alone.", found.display()),
                None => format!("Something else is where the app would put {name}."),
            },
            _ => format!("{name} isn't on PATH yet."),
        }
    }
}

/// The copy of `name` beside this app's executable.
pub fn launcher(app_dir: &Path, name: &str, os: Os) -> PathBuf {
    app_dir.join(if os == Os::Windows { format!("{name}.exe") } else { name.to_owned() })
}

/// A command inside some copy of Uplink Room, not another program: this app's layout (beside the
/// executable in `Uplink Room.app/Contents/MacOS`, or in the `Uplink Room` folder on Windows), the
/// Electron app's (`resources/bin`), or an AppImage's mount, which moves on every launch.
pub fn is_app_launcher(path: &str, name: &str) -> bool {
    let path = path.replace('\\', "/");
    let Some((dir, file)) = path.rsplit_once('/') else { return false };
    let file = file.to_ascii_lowercase();
    let named = file == name || file == format!("{name}.exe") || file == format!("{name}.cmd");
    named && (is_app_dir(dir) || dir.split('/').any(|part| part.starts_with(".mount_Uplink")))
}

/// A folder that holds some copy of Uplink Room's commands.
pub fn is_app_dir(dir: &str) -> bool {
    let dir = dir.replace('\\', "/").trim_end_matches('/').to_ascii_lowercase();
    ["/uplink room", "/uplink room.app/contents/macos", "/uplink room/resources/bin", "/uplink room.app/contents/resources/bin"]
        .iter()
        .any(|layout| dir.ends_with(layout))
}

// ---------- macOS and Linux ----------

/// What is at a path, without following it. Anything that can't be read counts as something.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    None,
    /// A link, as it reads, and where it leads.
    Link { reads: PathBuf, target: PathBuf },
    Other,
}

pub fn entry_at(path: &Path) -> Entry {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Entry::None,
        Ok(meta) if meta.file_type().is_symlink() => match std::fs::read_link(path) {
            Ok(reads) => {
                let target = path.parent().map_or_else(|| reads.clone(), |dir| dir.join(&reads));
                Entry::Link { reads, target }
            }
            Err(_) => Entry::Other,
        },
        _ => Entry::Other,
    }
}

fn runnable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && executable(&meta))
}

#[cfg(unix)]
fn executable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn executable(_: &std::fs::Metadata) -> bool {
    true
}

fn real(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

/// What a new terminal whose PATH is `dirs` runs for `name`, and what Add to PATH would do.
/// `appimage`: running from an AppImage (Linux).
pub fn read_unix(os: Os, name: &'static str, launcher: &Path, dirs: &[String], link_dir: &Path, appimage: bool) -> Command {
    let ours = real(launcher);
    let at_place = entry_at(&link_dir.join(name));
    let plan = |winner: Option<usize>| {
        Some(if os == Os::Mac { plan_mac(name, dirs, winner, link_dir, &at_place) } else { plan_linux(name, launcher, appimage) })
    };
    let command = |state, found: Option<PathBuf>, plan| Command { name, launcher: launcher.to_owned(), state, found, plan };
    // The first runnable one wins, as the shell's own lookup does. A relative entry is a folder
    // relative to wherever the terminal is, so it's passed over.
    for (index, dir) in dirs.iter().enumerate() {
        if !Path::new(dir).is_absolute() {
            continue;
        }
        let path = Path::new(dir).join(name);
        if !runnable(&path) {
            continue;
        }
        let target = real(&path);
        if target == ours {
            return command(State::Ours, Some(path), None);
        }
        let state = if is_app_launcher(&target.to_string_lossy(), name) { State::Stale } else { State::Other };
        return command(state, Some(path), plan(Some(index)));
    }
    // Nothing runs. Whatever is where the link would go is reported, never taken for nothing.
    let place = link_dir.join(name);
    match &at_place {
        Entry::Link { target, .. } if is_app_launcher(&target.to_string_lossy(), name) => {
            command(State::Stale, Some(place), plan(None))
        }
        Entry::Link { .. } | Entry::Other => command(State::Other, Some(place), plan(None)),
        Entry::None => command(State::Missing, None, plan(None)),
    }
}

/// The .deb links the commands into /usr/bin when it installs; the app doesn't run as root.
fn plan_linux(name: &str, launcher: &Path, appimage: bool) -> Plan {
    if appimage {
        return Plan::Cant(Cant::AppImage);
    }
    // A link in /usr/local/bin comes before the package's in /usr/bin. Without -f, ln stops if
    // something is already there.
    let manual = format!("sudo ln -s {} /usr/local/bin/{name}", sh_quote(&launcher.to_string_lossy()));
    Plan::Cant(Cant::Package { manual })
}

fn plan_mac(name: &str, dirs: &[String], winner: Option<usize>, link_dir: &Path, at_place: &Entry) -> Plan {
    let same = |dir: &String| Path::new(dir.trim_end_matches('/')) == link_dir;
    let Some(index) = dirs.iter().position(same) else { return Plan::Cant(Cant::FolderNotOnPath) };
    if winner.is_some_and(|winner| winner < index) {
        return Plan::Cant(Cant::Shadowed);
    }
    let at = link_dir.join(name);
    match at_place {
        Entry::None => Plan::Link { at, replaces: None },
        // Only another copy of Uplink Room is ever replaced.
        Entry::Link { reads, target } if is_app_launcher(&target.to_string_lossy(), name) => {
            Plan::Link { at, replaces: Some(reads.clone()) }
        }
        _ => Plan::Cant(Cant::Occupied),
    }
}

fn sh_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

/// The folders on PATH in a new terminal, from the person's login shell as Terminal starts it,
/// or None when it doesn't answer in time (bridgeCli.ts, `loginShellPath`, 5 seconds).
pub fn login_shell_path() -> Option<Vec<String>> {
    use std::process::{Command, Stdio};
    let shell = std::env::var("SHELL").ok().filter(|s| Path::new(s).is_absolute()).unwrap_or_else(|| "/bin/sh".into());
    let mark = "__uplink_room_path__";
    let mut child = Command::new(shell)
        .args(["-l", "-i", "-c", &format!("printf '{mark}%s{mark}' \"$PATH\"")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let started = std::time::Instant::now();
    // A startup file that waits on something can't hold the answer up.
    while child.try_wait().ok()?.is_none() {
        if started.elapsed() > std::time::Duration::from_secs(5) {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let mut out = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take()?, &mut out).ok()?;
    let (_, rest) = out.split_once(mark)?;
    let (path, _) = rest.split_once(mark)?;
    Some(path.split(':').map(str::to_owned).collect())
}

/// The PATH every macOS shell starts from, as path_helper builds it from /etc/paths and
/// /etc/paths.d; Linux's usual one.
pub fn default_path(os: Os) -> Vec<String> {
    if os != Os::Mac {
        return ["/usr/local/sbin", "/usr/local/bin", "/usr/sbin", "/usr/bin", "/sbin", "/bin"].map(String::from).to_vec();
    }
    let lines = |text: String| text.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect::<Vec<_>>();
    let mut dirs = lines(
        std::fs::read_to_string("/etc/paths").unwrap_or_else(|_| "/usr/local/bin\n/usr/bin\n/bin\n/usr/sbin\n/sbin".into()),
    );
    let mut extra: Vec<_> = std::fs::read_dir("/etc/paths.d").into_iter().flatten().flatten().map(|e| e.path()).collect();
    extra.sort();
    for file in extra {
        dirs.extend(lines(std::fs::read_to_string(file).unwrap_or_default()));
    }
    dirs
}

/// Exit codes of the administrator script: something appeared where nothing was, or a link it
/// read changed meanwhile (bridgeCli.ts).
const APPEARED: i32 = 17;
const CHANGED: i32 = 18;

/// One change to a link: make it where nothing is, point an old copy's link at this app, or take
/// this app's link away. `reads` is what the link read when the app looked.
#[derive(Clone, Debug)]
pub enum Change {
    Create { at: PathBuf, launcher: PathBuf },
    Replace { at: PathBuf, launcher: PathBuf, reads: PathBuf },
    Remove { at: PathBuf, reads: PathBuf },
}

impl Change {
    fn at(&self) -> &Path {
        match self {
            Change::Create { at, .. } | Change::Replace { at, .. } | Change::Remove { at, .. } => at,
        }
    }
}

/// Makes each change the app can make itself, then the rest through one administrator prompt,
/// which checks every one again before it makes any.
pub fn apply(changes: &[Change], link_dir: &Path) -> Result<(), String> {
    let mut prompt = Vec::new();
    for change in changes {
        if !direct(change, link_dir)? {
            prompt.push(change.clone());
        }
    }
    if prompt.is_empty() {
        return Ok(());
    }
    with_prompt(&prompt, link_dir)
}

/// Makes one change without a prompt; false when the folder needs an administrator.
fn direct(change: &Change, link_dir: &Path) -> Result<bool, String> {
    let at = change.at();
    let still = |reads: &PathBuf| matches!(entry_at(at), Entry::Link { reads: now, .. } if &now == reads);
    let changed = || format!("{} changed meanwhile. No changes made.", at.display());
    let done = match change {
        Change::Create { launcher, .. } => match std::fs::create_dir_all(link_dir).and_then(|_| symlink(launcher, at)) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(format!("{} already exists. No changes made.", at.display()));
            }
            done => done,
        },
        Change::Replace { launcher, reads, .. } => {
            if !still(reads) {
                return Err(changed());
            }
            // A new link renamed over the old one, so the command is never missing meanwhile.
            let name = at.file_name().unwrap_or_default().to_string_lossy();
            let temp = link_dir.join(format!(".{name}-{}", std::process::id()));
            symlink(launcher, &temp).and_then(|_| {
                std::fs::rename(&temp, at).inspect_err(|_| {
                    let _ = std::fs::remove_file(&temp);
                })
            })
        }
        Change::Remove { reads, .. } => {
            if !still(reads) {
                return Err(changed());
            }
            std::fs::remove_file(at)
        }
    };
    match done {
        Ok(()) => Ok(true),
        Err(e) if matches!(e.kind(), std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem) => Ok(false),
        Err(e) => Err(format!("Couldn't change {}: {e}", at.display())),
    }
}

#[cfg(unix)]
fn symlink(original: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(original, link)
}

#[cfg(not(unix))]
fn symlink(_original: &Path, _link: &Path) -> std::io::Result<()> {
    Err(std::io::Error::other("links are made on macOS only"))
}

/// The shell script the administrator prompt runs: every check first, then every change. Its
/// arguments are the folder, then three for each change (the launcher, the link, and what the
/// link read), so no path is ever spliced into it (TN2065, `quoted form of`).
pub fn admin_script(changes: &[Change]) -> String {
    let item = |n: usize| format!("\" & quoted form of item {n} of argv & \"");
    let mut checks = String::new();
    let mut makes = Vec::new();
    for (i, change) in changes.iter().enumerate() {
        let (launcher, link, old) = (item(2 + 3 * i), item(3 + 3 * i), item(4 + 3 * i));
        let same = format!("if [ ! -L {link} ] || [ \\\"$(/usr/bin/readlink {link})\\\" != {old} ]; then exit {CHANGED}; fi; ");
        match change {
            Change::Create { .. } => {
                checks += &format!("if [ -e {link} ] || [ -L {link} ]; then exit {APPEARED}; fi; ");
                makes.push(format!("/bin/ln -s {launcher} {link}"));
            }
            Change::Replace { .. } => {
                checks += &same;
                makes.push(format!("/bin/ln -sfh {launcher} {link}"));
            }
            Change::Remove { .. } => {
                checks += &same;
                makes.push(format!("/bin/rm {link}"));
            }
        }
    }
    let command = format!("\"{checks}/bin/mkdir -p {} && {}\"", item(1), makes.join(" && "));
    let adds = changes.iter().any(|c| !matches!(c, Change::Remove { .. }));
    let prompt = if adds { "add uplink and uplink-bridge to" } else { "remove uplink and uplink-bridge from" };
    [
        "on run argv".to_owned(),
        format!("do shell script {command} with prompt \"Uplink Room wants to {prompt} \" & item 1 of argv & \".\" with administrator privileges"),
        "end run".to_owned(),
    ]
    .join("\n")
}

fn with_prompt(changes: &[Change], link_dir: &Path) -> Result<(), String> {
    let mut args = vec![link_dir.to_string_lossy().into_owned()];
    for change in changes {
        let (launcher, at, reads) = match change {
            Change::Create { at, launcher } => (launcher.as_path(), at, Path::new("")),
            Change::Replace { at, launcher, reads } => (launcher.as_path(), at, reads.as_path()),
            Change::Remove { at, reads } => (Path::new(""), at, reads.as_path()),
        };
        args.extend([launcher, at.as_path(), reads].map(|p| p.to_string_lossy().into_owned()));
    }
    let out = std::process::Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(admin_script(changes))
        .args(&args)
        .output()
        .map_err(|e| format!("Couldn't ask for an administrator: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let message = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    // -128 is AppleScript's "User canceled"; a shell's exit status comes last, in parentheses.
    if message.contains("-128") || message.contains("User cancel") {
        return Err("Canceled. No changes made.".into());
    }
    if message.contains(&format!("({APPEARED})")) || message.contains(&format!("({CHANGED})")) {
        return Err(format!("{LINK_DIR} changed meanwhile. No changes made."));
    }
    Err(format!("Couldn't change {LINK_DIR}: {}", message.lines().last().unwrap_or("osascript failed")))
}

/// The changes Add to PATH makes for these commands.
pub fn adds(commands: &[Command]) -> Vec<Change> {
    commands
        .iter()
        .filter_map(|c| match &c.plan {
            Some(Plan::Link { at, replaces: None }) => Some(Change::Create { at: at.clone(), launcher: c.launcher.clone() }),
            Some(Plan::Link { at, replaces: Some(reads) }) => {
                Some(Change::Replace { at: at.clone(), launcher: c.launcher.clone(), reads: reads.clone() })
            }
            _ => None,
        })
        .collect()
}

/// The changes Remove from PATH makes: this app's own links in `link_dir`, and nothing else.
pub fn removes(commands: &[Command], link_dir: &Path) -> Vec<Change> {
    commands
        .iter()
        .filter_map(|c| {
            let at = link_dir.join(c.name);
            match entry_at(&at) {
                Entry::Link { reads, target } if real(&target) == real(&c.launcher) => Some(Change::Remove { at, reads }),
                _ => None,
            }
        })
        .collect()
}

// ---------- Windows ----------

/// Reads the user's and the system's PATH as stored, `%VARS%` unexpanded, with each value's
/// registry type (bridgeCli.ts, `READ_PATHS_SCRIPT`): reading through .NET's default expands
/// them, and writing that back would freeze them.
const READ_PATHS: &str = r#"
$opt = [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames
function Read-PathValue($root, $name) {
  $key = $root.OpenSubKey($name)
  if ($null -eq $key) { return $null }
  try {
    if ($key.GetValueNames() -contains 'Path') {
      return @{ value = [string]$key.GetValue('Path', '', $opt); kind = $key.GetValueKind('Path').ToString() }
    }
    return $null
  } finally { $key.Close() }
}
$user = Read-PathValue ([Microsoft.Win32.Registry]::CurrentUser) 'Environment'
$machine = Read-PathValue ([Microsoft.Win32.Registry]::LocalMachine) 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment'
[pscustomobject]@{ user = $user.value; userKind = $user.kind; machine = $machine.value; machineKind = $machine.kind } | ConvertTo-Json -Compress
"#;

/// Writes the user's PATH with the registry type it had, refusing when it changed since the app
/// read it, then tells running programs (WM_SETTINGCHANGE "Environment"), as Microsoft's
/// "Environment Variables" page says (bridgeCli.ts, `WRITE_PATH_SCRIPT`).
const WRITE_PATH: &str = r#"
$key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
try {
  $opt = [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames
  $had = $key.GetValueNames() -contains 'Path'
  $now = if ($had) { [string]$key.GetValue('Path', '', $opt) } else { '' }
  $nowKind = if ($had) { $key.GetValueKind('Path').ToString() } else { '' }
  $kindChanged = $had -and ($nowKind -ne $env:UPLINK_PATH_KIND)
  if (($had -ne ($env:UPLINK_PATH_HAD -eq '1')) -or ($now -cne [string]$env:UPLINK_PATH_BEFORE) -or $kindChanged) {
    throw 'Your PATH changed while the app was reading it. Try again.'
  }
  $key.SetValue('Path', $env:UPLINK_PATH_AFTER, [Microsoft.Win32.RegistryValueKind]$env:UPLINK_PATH_KIND)
} finally { $key.Close() }
if (-not ('UplinkRoom.Environment' -as [Type])) {
  Add-Type -Namespace UplinkRoom -Name Environment -MemberDefinition @'
[DllImport("user32.dll", SetLastError = true, CharSet = CharSet.Auto)]
public static extern IntPtr SendMessageTimeout(IntPtr hWnd, uint Msg, UIntPtr wParam, string lParam, uint fuFlags, uint uTimeout, out UIntPtr lpdwResult);
'@
}
$result = [UIntPtr]::Zero
# HWND_BROADCAST, WM_SETTINGCHANGE, SMTO_ABORTIFHUNG, at most 5 seconds.
[UplinkRoom.Environment]::SendMessageTimeout([IntPtr]0xffff, 0x1a, [UIntPtr]::Zero, 'Environment', 2, 5000, [ref]$result) | Out-Null
"#;

/// The user's and the system's PATH values as stored, and their registry types.
#[derive(Clone, Debug, Default)]
pub struct WindowsPaths {
    pub user: Option<String>,
    pub user_kind: Option<String>,
    pub machine: Option<String>,
    pub machine_kind: Option<String>,
}

pub fn read_windows_paths() -> Result<WindowsPaths, String> {
    let out = powershell(READ_PATHS, &[])?;
    let value: Value = serde_json::from_str(out.trim()).map_err(|e| format!("Couldn't read your PATH: {e}"))?;
    let field = |name: &str| value[name].as_str().map(str::to_owned);
    Ok(WindowsPaths {
        user: field("user"),
        user_kind: field("userKind"),
        machine: field("machine"),
        machine_kind: field("machineKind"),
    })
}

/// Writes `after` as the user's PATH, if it's still what `paths` read.
pub fn write_user_path(paths: &WindowsPaths, after: &str) -> Result<(), String> {
    // The type it has, or Windows' own for a user PATH when there's none yet.
    let kind = paths.user_kind.as_deref().filter(|_| paths.user.is_some()).unwrap_or("ExpandString");
    if kind != "ExpandString" && kind != "String" {
        return Err(format!("Your PATH is stored as {kind}, which the app doesn't change."));
    }
    let had = if paths.user.is_some() { "1" } else { "0" };
    let before = paths.user.as_deref().unwrap_or("");
    powershell(
        WRITE_PATH,
        &[("UPLINK_PATH_HAD", had), ("UPLINK_PATH_BEFORE", before), ("UPLINK_PATH_KIND", kind), ("UPLINK_PATH_AFTER", after)],
    )
    .map(drop)
}

/// A failure's message comes back on stdout after this mark: with -EncodedCommand, Windows
/// PowerShell writes its error records to stderr as CLIXML, not text (PowerShell/PowerShell#5912).
const PS_ERROR: &str = "__uplink_room_error__";

/// Runs a script in Windows PowerShell, which every Windows 10 and 11 has, without the person's
/// profile, with `vars` in its environment.
fn powershell(script: &str, vars: &[(&str, &str)]) -> Result<String, String> {
    use base64::Engine;
    let wrapped = format!(
        "$ErrorActionPreference = 'Stop'\ntry {{ [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 }} catch {{}}\ntry {{\n{script}\n}} catch {{\n  [Console]::Out.Write('{PS_ERROR}' + $_.Exception.Message)\n  exit 1\n}}"
    );
    let utf16: Vec<u8> = wrapped.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let encoded = base64::engine::general_purpose::STANDARD.encode(utf16);
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let exe = Path::new(&root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let mut command = std::process::Command::new(exe);
    command.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand", &encoded]);
    command.envs(vars.iter().copied()).stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let out = command.output().map_err(|e| format!("Couldn't run PowerShell: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    if out.status.success() {
        return Ok(text);
    }
    Err(match text.split_once(PS_ERROR) {
        Some((_, message)) => message.trim().to_owned(),
        None => format!("PowerShell exited with {}", out.status),
    })
}

/// The extensions cmd and PowerShell run without being typed, in Windows' default PATHEXT order.
const RUNNABLE: [&str; 4] = [".com", ".exe", ".bat", ".cmd"];

/// What a new terminal runs for `name`: Windows builds a program's PATH from the system's folders,
/// then the user's. The app changes only the user's, so one found among the system's shadows it.
pub fn read_windows(name: &'static str, launcher: &Path, paths: &WindowsPaths, env: impl Fn(&str) -> Option<String>) -> Command {
    let launcher_text = launcher.to_string_lossy();
    let dir = launcher_text.rsplit_once(['\\', '/']).map_or("", |(dir, _)| dir);
    let ours = windows_key(dir);
    let command = |state, found: Option<PathBuf>, plan| Command { name, launcher: launcher.to_owned(), state, found, plan };
    let system = windows_folders(paths.machine.as_deref(), paths.machine_kind.as_deref(), &env).into_iter().map(|f| (f, true));
    let user = windows_folders(paths.user.as_deref(), paths.user_kind.as_deref(), &env).into_iter().map(|f| (f, false));
    for (folder, system) in system.chain(user) {
        if !is_fully_qualified_windows(&folder) {
            continue;
        }
        if windows_key(&folder) == ours {
            return command(State::Ours, Some(launcher.to_owned()), None);
        }
        for ext in RUNNABLE {
            let path = Path::new(&folder).join(format!("{name}{ext}"));
            if path.exists() {
                let state = if is_app_dir(&folder) { State::Stale } else { State::Other };
                let plan = Some(if system { Plan::Cant(Cant::Shadowed) } else { Plan::UserPath });
                return command(state, Some(path), plan);
            }
        }
    }
    command(State::Missing, None, Some(Plan::UserPath))
}

/// Expands `%NAME%` in a Windows PATH entry; names ignore case, and unknown ones stay.
pub fn expand_windows(value: &str, env: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = value;
    while let Some(start) = rest.find('%') {
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) if end > 0 && !after[..end].contains(';') => {
                let name = &after[..end];
                out += &rest[..start];
                match env(&name.to_ascii_uppercase()).or_else(|| env(name)) {
                    Some(value) => out += &value,
                    None => out += &rest[start..start + end + 2],
                }
                rest = &after[end + 1..];
            }
            _ => {
                out += &rest[..=start];
                rest = after;
            }
        }
    }
    out + rest
}

/// One spelling for comparing Windows folders: unquoted, backslashes, no doubled or trailing
/// ones, lower case.
pub fn windows_key(dir: &str) -> String {
    let dir = dir.trim();
    let dir = dir.strip_prefix('"').and_then(|d| d.strip_suffix('"')).unwrap_or(dir);
    let dir = dir.replace('/', "\\");
    let (lead, body) = if let Some(body) = dir.strip_prefix('\\') { ("\\", body) } else { ("", dir.as_str()) };
    let mut key = String::from(lead);
    for c in body.chars() {
        if !(c == '\\' && key.ends_with('\\') && key.len() > lead.len()) {
            key.push(c);
        }
    }
    key.trim_end_matches('\\').to_lowercase()
}

/// A PATH value's folders as PowerShell searches them: an expandable value (REG_EXPAND_SZ) is
/// expanded first and split after; a plain one (REG_SZ) is taken literally.
pub fn windows_folders(raw: Option<&str>, kind: Option<&str>, env: impl Fn(&str) -> Option<String>) -> Vec<String> {
    let raw = raw.unwrap_or("");
    let value = if kind == Some("ExpandString") { expand_windows(raw, env) } else { raw.to_owned() };
    value
        .split(';')
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            let entry = entry.trim();
            entry.strip_prefix('"').and_then(|e| e.strip_suffix('"')).unwrap_or(entry).to_owned()
        })
        .collect()
}

/// A folder named in full (`C:\...` or `\\server\share`); anything else is found from the folder
/// PowerShell is in.
pub fn is_fully_qualified_windows(path: &str) -> bool {
    let b = path.as_bytes();
    let sep = |c: u8| c == b'\\' || c == b'/';
    (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && sep(b[2]))
        || (b.len() >= 3 && sep(b[0]) && sep(b[1]) && !sep(b[2]))
}

fn split_windows_path(raw: Option<&str>) -> impl Iterator<Item = &str> {
    raw.unwrap_or("").split(';').filter(|entry| !entry.trim().is_empty())
}

/// The user's PATH with `dir` first. Every entry stays as written and in order, except `dir`
/// itself, which moves to the front, and a copy of Uplink Room's folder whose `uplink-bridge` is
/// gone (`gone`). An entry holding a `%VAR%` is never removed: it may name other folders too.
pub fn with_dir_first(raw: Option<&str>, dir: &str, gone: impl Fn(&str) -> bool) -> String {
    let ours = windows_key(dir);
    let kept = split_windows_path(raw).filter(|entry| {
        entry.contains('%') || (windows_key(entry) != ours && !(is_app_dir(entry) && gone(entry)))
    });
    std::iter::once(dir).chain(kept).collect::<Vec<_>>().join(";")
}

/// The user's PATH without `dir`, the other entries as written.
pub fn without_dir(raw: Option<&str>, dir: &str) -> String {
    let ours = windows_key(dir);
    split_windows_path(raw).filter(|entry| entry.contains('%') || windows_key(entry) != ours).collect::<Vec<_>>().join(";")
}

/// Whether the user's PATH names `dir`, the one entry Remove from PATH takes away.
pub fn user_path_has(raw: Option<&str>, dir: &str) -> bool {
    let ours = windows_key(dir);
    split_windows_path(raw).any(|entry| !entry.contains('%') && windows_key(entry) == ours)
}
