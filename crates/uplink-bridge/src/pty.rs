//! A terminal's program on a pseudo-terminal (portable-pty: a Unix pty, or a ConPTY on Windows).
//! Three threads serve each one, so a program that writes a lot, reads slowly or never exits holds
//! up only its own terminal: one reads its output, one writes what is typed, one waits for it to
//! exit.

use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use portable_pty::{Child, ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use tokio::sync::mpsc::UnboundedSender;

use crate::shell::Shell;

/// How long an exit waits for the program's last output: a program can exit before the pty has
/// handed over everything it wrote (DESTROY_SOCKET_TIMEOUT_MS in node-pty 1.1.0's
/// lib/unixTerminal.js, which the TypeScript bridge ran on).
const LAST_OUTPUT_WAIT: Duration = Duration::from_millis(200);

pub enum PtyEvent {
    Output(Vec<u8>),
    /// The program exited, with its exit code; one killed by signal N exits with 128 + N, as a
    /// shell reports it.
    Exited(Option<i64>),
}

pub struct Pty {
    master: Box<dyn MasterPty + Send>,
    input: mpsc::Sender<Vec<u8>>,
    killer: Box<dyn ChildKiller + Send + Sync>,
}

impl Pty {
    /// Starts `shell` in `cwd` with `env` added to and `remove` taken from this process's
    /// environment. Its output and exit go to `events`, tagged with `key`.
    pub fn spawn(
        shell: &Shell,
        cwd: &Path,
        env: &[(&str, &str)],
        remove: &[&str],
        size: (u16, u16),
        key: u64,
        events: UnboundedSender<(u64, PtyEvent)>,
    ) -> Result<Self, String> {
        // portable-pty would start the program in the home folder instead.
        if !cwd.is_dir() {
            return Err(format!("{} isn't a folder on this machine.", cwd.display()));
        }
        let failed = |e: String| format!("Could not start {}: {e}", shell.file);
        let pair = native_pty_system()
            .openpty(pty_size(size))
            .map_err(|e| failed(e.to_string()))?;
        let mut command = CommandBuilder::new(&shell.file);
        command.args(&shell.args);
        command.cwd(cwd);
        for (name, value) in env {
            command.env(name, value);
        }
        for name in remove {
            command.env_remove(name);
        }
        let mut child = pair.slave.spawn_command(command).map_err(|e| failed(e.to_string()))?;
        // Only the program holds the terminal's other end now, so the output ends when it does.
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().map_err(|e| failed(e.to_string()))?;
        let mut writer = pair.master.take_writer().map_err(|e| failed(e.to_string()))?;
        let killer = child.clone_killer();

        let (drained, all_read) = mpsc::channel::<()>();
        let output = events.clone();
        thread::spawn(move || {
            let mut buffer = vec![0; 64 * 1024];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(n) => {
                        if output.send((key, PtyEvent::Output(buffer[..n].to_vec()))).is_err() {
                            break;
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            drop(drained);
        });

        let exited = Arc::new(AtomicBool::new(false));
        let (input, typed) = mpsc::channel::<Vec<u8>>();
        let gone = Arc::clone(&exited);
        thread::spawn(move || {
            for data in typed {
                if writer.write_all(&data).and_then(|()| writer.flush()).is_err() {
                    break;
                }
            }
            // On Unix, dropping the writer types a newline and end-of-file into the terminal
            // (portable-pty's UnixMasterWriter), which would run whatever waits at a prompt. So
            // it's dropped only once the program has exited.
            if !gone.load(Ordering::SeqCst) {
                std::mem::forget(writer);
            }
        });

        thread::spawn(move || {
            let code = exit_code(&mut child);
            exited.store(true, Ordering::SeqCst);
            let _ = all_read.recv_timeout(LAST_OUTPUT_WAIT);
            let _ = events.send((key, PtyEvent::Exited(code)));
        });

        Ok(Self {
            master: pair.master,
            input,
            killer,
        })
    }

    /// The program's end of the terminal, such as `/dev/pts/3`; none on Windows.
    #[cfg(unix)]
    pub fn tty(&self) -> Option<PathBuf> {
        self.master.tty_name()
    }

    /// The program's end of the terminal, such as `/dev/pts/3`; none on Windows.
    #[cfg(not(unix))]
    pub fn tty(&self) -> Option<PathBuf> {
        None
    }

    pub fn write(&self, data: &str) {
        let _ = self.input.send(data.as_bytes().to_vec());
    }

    pub fn resize(&self, size: (u16, u16)) {
        // Fails only once the program has exited, which its exit reports.
        let _ = self.master.resize(pty_size(size));
    }

    /// Ends the program: SIGHUP on Unix, as a terminal closing does; on Windows the shell is
    /// terminated, and the programs still attached to its console end when the console closes,
    /// with this `Pty`.
    pub fn kill(&mut self) {
        // portable-pty 0.9.0's Windows killer reports an error exactly when it succeeded, and an
        // exit is reported however the program ends, so the answer tells nothing.
        let _ = self.killer.kill();
    }
}

/// Has Windows end this process's terminals, and every program started in them, once the bridge
/// has exited, however it exited: the bridge joins a job that ends with its last handle, which only
/// the bridge holds. A console host and its programs join the job as the bridge starts them. (On
/// Unix, closing the bridge's end of a pty hangs up its programs, as closing a terminal does.)
#[cfg(windows)]
pub fn end_terminals_with_bridge() {
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // The job's handle is never closed: closing it is what ends the terminals.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if !job.is_null()
            && SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) != 0
        {
            AssignProcessToJobObject(job, GetCurrentProcess());
        }
    }
}

fn pty_size((cols, rows): (u16, u16)) -> PtySize {
    PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

#[cfg(unix)]
fn exit_code(child: &mut Box<dyn Child + Send + Sync>) -> Option<i64> {
    use std::os::unix::process::ExitStatusExt;
    // portable-pty's own status names the signal but not its number, so the wait is std's.
    let child: &mut dyn Child = &mut **child;
    let status = child
        .downcast_mut::<std::process::Child>()
        .expect("portable-pty starts Unix programs as std::process::Child")
        .wait()
        .ok()?;
    status.signal().map(|signal| 128 + signal).or(status.code()).map(i64::from)
}

#[cfg(windows)]
fn exit_code(child: &mut Box<dyn Child + Send + Sync>) -> Option<i64> {
    child.wait().ok().map(|status| i64::from(status.exit_code()))
}
