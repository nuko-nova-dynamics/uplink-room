//! The computer's own sound for a screen share, without the app's own: the call's sound would
//! otherwise go back out to everyone in it.
//!
//! - Windows: WASAPI's process loopback, of every app but this one and what it started (Windows 10
//!   version 2004 or later).
//! - Linux: PulseAudio's protocol, which PipeWire speaks too: each other app's stream, recorded on
//!   its own from its sink's monitor, and mixed here. Apps that start playing join within seconds.
//! - macOS: not yet. Its system sound tap (Core Audio, macOS 14.4) takes the app's own sound
//!   along unless the tap is built to leave this process out, and ScreenCaptureKit's sound needs
//!   a Swift bridge; neither can be built or tried here, so the share picker says it isn't
//!   available (`SHARE_SOUND`).
//!
//! Whatever the platform, the sound is mixed and paced here in 10 ms chunks of 48 kHz stereo, with
//! silence while nothing plays, as LiveKit's audio source takes it.

#[cfg(any(target_os = "windows", target_os = "linux"))]
use std::collections::VecDeque;
use std::sync::atomic::AtomicBool;
#[cfg(any(target_os = "windows", target_os = "linux"))]
use std::sync::atomic::Ordering;
#[cfg(any(target_os = "windows", target_os = "linux"))]
use std::sync::{Arc, Mutex};
#[cfg(any(target_os = "windows", target_os = "linux"))]
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;

pub(super) const RATE: u32 = 48_000;
pub(super) const CHANNELS: u32 = 2;

/// Captures the computer's sound, other than the app's own, as 10 ms chunks of interleaved 16-bit
/// stereo at 48 kHz to `out`, until `stop`.
#[cfg(target_os = "windows")]
pub(super) fn capture(out: &UnboundedSender<Vec<i16>>, stop: &AtomicBool) -> Result<(), String> {
    windows::capture(out, stop)
}

#[cfg(target_os = "linux")]
pub(super) fn capture(out: &UnboundedSender<Vec<i16>>, stop: &AtomicBool) -> Result<(), String> {
    linux::capture(out, stop)
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
pub(super) fn capture(_: &UnboundedSender<Vec<i16>>, _: &AtomicBool) -> Result<(), String> {
    Err(super::super::NO_SHARE_SOUND.into())
}

/// Samples in a 10 ms chunk.
#[cfg(any(target_os = "windows", target_os = "linux"))]
const CHUNK: usize = (RATE / 100 * CHANNELS) as usize;
/// An app's sound starts once 20 ms of it is in, so a late packet doesn't leave a gap at once.
#[cfg(any(target_os = "windows", target_os = "linux"))]
const PRIME: usize = CHUNK * 2;
/// The most of an app's sound kept waiting: anything older goes, so it never falls behind.
#[cfg(any(target_os = "windows", target_os = "linux"))]
const MOST: usize = CHUNK * 20;

/// One app's sound waiting to be mixed, as interleaved stereo at 48 kHz.
#[cfg(any(target_os = "windows", target_os = "linux"))]
#[derive(Default)]
struct Queue {
    samples: VecDeque<f32>,
    flowing: bool,
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
type Shared = Arc<Mutex<Queue>>;

#[cfg(any(target_os = "windows", target_os = "linux"))]
fn push(queue: &Shared, samples: impl IntoIterator<Item = f32>) {
    let mut queue = queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    queue.samples.extend(samples);
    let over = queue.samples.len().saturating_sub(MOST);
    queue.samples.drain(..over);
}

/// Adds the queue's next chunk into `mix`, once it has enough to start.
#[cfg(any(target_os = "windows", target_os = "linux"))]
fn take(queue: &Shared, mix: &mut [f32]) {
    let mut queue = queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if !queue.flowing {
        if queue.samples.len() < PRIME {
            return;
        }
        queue.flowing = true;
    }
    let n = mix.len().min(queue.samples.len());
    for (into, sample) in mix.iter_mut().zip(queue.samples.drain(..n)) {
        *into += sample;
    }
    if n < mix.len() {
        queue.flowing = false;
    }
}

/// Every 10 ms, mixes the queues `queues` gives into a chunk for `out`, until `stop`.
#[cfg(any(target_os = "windows", target_os = "linux"))]
fn pace(
    out: &UnboundedSender<Vec<i16>>,
    stop: &AtomicBool,
    mut queues: impl FnMut() -> Result<Vec<Shared>, String>,
) -> Result<(), String> {
    let tick = Duration::from_millis(10);
    let mut next = Instant::now();
    let mut mix = vec![0.0_f32; CHUNK];
    while !stop.load(Ordering::Relaxed) {
        mix.fill(0.0);
        for queue in queues()? {
            take(&queue, &mut mix);
        }
        let chunk = mix.iter().map(|sample| (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16).collect();
        if out.send(chunk).is_err() {
            return Ok(());
        }
        next += tick;
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else if now - next > tick * 10 {
            // Asleep, or held up: start the beat again rather than rush to catch up.
            next = now;
        }
    }
    Ok(())
}

#[cfg(target_os = "windows")]
mod windows {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use tokio::sync::mpsc::UnboundedSender;
    use wasapi::{AudioClient, Direction, SampleType, StreamMode, WaveFormat};

    use super::{CHANNELS, RATE, Shared, pace, push};

    const NO_SOUND: &str = "Couldn't capture your computer's sound. Sharing it needs Windows 10 version 2004 or later.";

    pub(super) fn capture(out: &UnboundedSender<Vec<i16>>, stop: &AtomicBool) -> Result<(), String> {
        let queue = Shared::default();
        let done = Arc::new(AtomicBool::new(false));
        let failed = Arc::new(Mutex::new(None::<String>));
        let (recording, finished, failing) = (queue.clone(), done.clone(), failed.clone());
        let recorder = std::thread::spawn(move || {
            if let Err(problem) = record(&recording, &finished) {
                *failing.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(problem);
            }
        });
        let paced = pace(out, stop, || match failed.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take() {
            Some(problem) => Err(problem),
            None => Ok(vec![queue.clone()]),
        });
        done.store(true, Ordering::Relaxed);
        let _ = recorder.join();
        paced
    }

    /// Records every app's sound but this one's (and what it started) into `queue`, until `done`.
    fn record(queue: &Shared, done: &AtomicBool) -> Result<(), String> {
        let _ = wasapi::initialize_mta();
        let format = WaveFormat::new(32, 32, SampleType::Float, RATE as usize, CHANNELS as usize, None);
        let mut client =
            AudioClient::new_application_loopback_client(std::process::id(), false).map_err(|_| NO_SOUND)?;
        let mode = StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: 0 };
        client.initialize_client(&format, Direction::Capture, mode, None).map_err(|_| NO_SOUND)?;
        let event = client.set_get_eventhandle().map_err(|_| NO_SOUND)?;
        let capture = client.get_audiocaptureclient().map_err(|_| NO_SOUND)?;
        client.start_stream().map_err(|_| NO_SOUND)?;
        let mut bytes = VecDeque::new();
        while !done.load(Ordering::Relaxed) {
            // No event while nothing plays: that's silence, not a failure.
            if event.wait_for_event(100).is_err() {
                continue;
            }
            while capture.get_next_packet_size().ok().flatten().unwrap_or(0) > 0 {
                if capture.read_from_device_to_deque(&mut bytes).is_err() {
                    break;
                }
            }
            let whole = bytes.len() / 4 * 4;
            let raw: Vec<u8> = bytes.drain(..whole).collect();
            push(queue, raw.as_chunks::<4>().0.iter().map(|sample| f32::from_le_bytes(*sample)).collect::<Vec<_>>());
        }
        let _ = client.stop_stream();
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashMap;
    use std::ffi::CString;
    use std::io::{BufReader, Cursor, Read};
    use std::net::Shutdown;
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use pulseaudio::protocol::{self, Command, Prop, Props};
    use tokio::sync::mpsc::UnboundedSender;

    use super::{CHANNELS, CHUNK, RATE, Shared, pace, push};

    const NO_SOUND: &str =
        "Couldn't capture your computer's sound. Sharing it needs PulseAudio, or PipeWire with its PulseAudio server.";
    /// How often the apps playing are looked at again.
    const RESCAN: Duration = Duration::from_secs(2);

    type Socket = BufReader<UnixStream>;

    /// One other app's stream, recorded on its own.
    struct Recorder {
        queue: Shared,
        /// Shut down to stop the recording.
        socket: UnixStream,
        ended: Arc<AtomicBool>,
    }

    impl Drop for Recorder {
        fn drop(&mut self) {
            let _ = self.socket.shutdown(Shutdown::Both);
        }
    }

    pub(super) fn capture(out: &UnboundedSender<Vec<i16>>, stop: &AtomicBool) -> Result<(), String> {
        let (mut control, version) = connect()?;
        let mut seq = 2;
        let mut recorders: HashMap<u32, Recorder> = HashMap::new();
        let mut scanned: Option<Instant> = None;
        pace(out, stop, || {
            if scanned.is_none_or(|at| at.elapsed() >= RESCAN) {
                scanned = Some(Instant::now());
                let playing = playing(&mut control, version, &mut seq)?;
                recorders.retain(|input, recorder| playing.contains_key(input) && !recorder.ended.load(Ordering::Relaxed));
                for (input, monitor) in playing {
                    if !recorders.contains_key(&input)
                        && let Ok(recorder) = record(input, monitor)
                    {
                        recorders.insert(input, recorder);
                    }
                }
            }
            Ok(recorders.values().map(|recorder| recorder.queue.clone()).collect())
        })
    }

    /// Connects to the sound server, as the protocol's own examples do.
    fn connect() -> Result<(Socket, u16), String> {
        let path = pulseaudio::socket_path_from_env().ok_or(NO_SOUND)?;
        let mut socket = BufReader::new(UnixStream::connect(path).map_err(|_| NO_SOUND)?);
        let cookie = pulseaudio::cookie_path_from_env().and_then(|path| std::fs::read(path).ok()).unwrap_or_default();
        let auth = protocol::AuthParams { version: protocol::MAX_VERSION, supports_shm: false, supports_memfd: false, cookie };
        protocol::write_command_message(socket.get_mut(), 0, &Command::Auth(auth), protocol::MAX_VERSION)
            .map_err(|_| NO_SOUND)?;
        let (_, reply) =
            protocol::read_reply_message::<protocol::AuthReply>(&mut socket, protocol::MAX_VERSION).map_err(|_| NO_SOUND)?;
        let version = protocol::MAX_VERSION.min(reply.version);
        let mut props = Props::new();
        props.set(Prop::ApplicationName, CString::from(c"Uplink Room"));
        protocol::write_command_message(socket.get_mut(), 1, &Command::SetClientName(props), version)
            .map_err(|_| NO_SOUND)?;
        protocol::read_reply_message::<protocol::SetClientNameReply>(&mut socket, version).map_err(|_| NO_SOUND)?;
        Ok((socket, version))
    }

    /// The streams other apps are playing, each with its sink's monitor.
    fn playing(control: &mut Socket, version: u16, seq: &mut u32) -> Result<HashMap<u32, u32>, String> {
        *seq += 1;
        protocol::write_command_message(control.get_mut(), *seq, &Command::GetSinkInfoList, version)
            .map_err(|_| NO_SOUND)?;
        let (_, sinks) = protocol::read_reply_message::<protocol::SinkInfoList>(control, version).map_err(|_| NO_SOUND)?;
        let monitors: HashMap<u32, u32> =
            sinks.iter().filter_map(|sink| Some((sink.index, sink.monitor_source_index?))).collect();
        *seq += 1;
        protocol::write_command_message(control.get_mut(), *seq, &Command::GetSinkInputInfoList, version)
            .map_err(|_| NO_SOUND)?;
        let (_, inputs) =
            protocol::read_reply_message::<protocol::SinkInputInfoList>(control, version).map_err(|_| NO_SOUND)?;
        let us = std::process::id();
        Ok(inputs
            .iter()
            .filter(|input| process(&input.props) != Some(us))
            .filter_map(|input| Some((input.index, *monitors.get(&input.sink_index)?)))
            .collect())
    }

    /// The process a stream belongs to, as its client says.
    fn process(props: &Props) -> Option<u32> {
        let bytes = props.get(Prop::ApplicationProcessId)?;
        std::str::from_utf8(bytes).ok()?.trim_end_matches('\0').trim().parse().ok()
    }

    /// Starts recording one app's stream (`input`) from its sink's monitor, as 48 kHz stereo.
    fn record(input: u32, monitor: u32) -> Result<Recorder, String> {
        let (mut socket, version) = connect()?;
        let params = protocol::RecordStreamParams {
            sample_spec: protocol::SampleSpec {
                format: protocol::SampleFormat::Float32Le,
                channels: CHANNELS as u8,
                sample_rate: RATE,
            },
            channel_map: protocol::ChannelMap::stereo(),
            source_index: Some(monitor),
            direct_on_input_index: Some(input),
            buffer_attr: protocol::stream::BufferAttr {
                max_length: u32::MAX,
                target_length: u32::MAX,
                pre_buffering: u32::MAX,
                minimum_request_length: u32::MAX,
                fragment_size: (CHUNK * 4) as u32,
            },
            flags: protocol::stream::StreamFlags { adjust_latency: true, ..Default::default() },
            ..Default::default()
        };
        protocol::write_command_message(socket.get_mut(), 2, &Command::CreateRecordStream(params), version)
            .map_err(|_| NO_SOUND)?;
        protocol::read_reply_message::<protocol::CreateRecordStreamReply>(&mut socket, version)
            .map_err(|_| NO_SOUND)?;
        let shutter = socket.get_ref().try_clone().map_err(|_| NO_SOUND)?;
        let queue = Shared::default();
        let ended = Arc::new(AtomicBool::new(false));
        let (filling, ending) = (queue.clone(), ended.clone());
        std::thread::spawn(move || {
            let _ = read(&mut socket, version, &filling);
            ending.store(true, Ordering::Relaxed);
        });
        Ok(Recorder { queue, socket: shutter, ended })
    }

    /// Reads a recording into `queue` until the stream or the connection ends.
    fn read(socket: &mut Socket, version: u16, queue: &Shared) -> Result<(), String> {
        let mut bytes = Vec::new();
        loop {
            let descriptor = protocol::read_descriptor(socket).map_err(|e| e.to_string())?;
            bytes.resize(descriptor.length as usize, 0);
            socket.read_exact(&mut bytes).map_err(|e| e.to_string())?;
            if descriptor.channel == u32::MAX {
                // The server's word: only a stream it ended matters here.
                let said = Command::read_tag_prefixed(&mut Cursor::new(&bytes), version);
                if matches!(said, Ok((_, Command::RecordStreamKilled(_)))) {
                    return Ok(());
                }
                continue;
            }
            push(queue, bytes.as_chunks::<4>().0.iter().map(|sample| f32::from_le_bytes(*sample)).collect::<Vec<_>>());
        }
    }
}
