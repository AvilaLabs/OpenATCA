#![forbid(unsafe_code)]
//! `oa-display-screen`: the reference display on a DRM device, fed by the engine at a socket.

use oa_display_present::{
    input_event_is_action_press, open_evdev, open_kms, EvdevInput, InputDeviceError,
    InputRecordKind, KmsDisplay, KmsError, KmsLifecycle, PixelFrame, EV_KEY,
};
use oa_display_screen::desk::{Desk, Key};
use oa_display_screen::entries::Entries;
use oa_display_screen::screen::Screen;
use oa_display_stream::Paths;
use oa_reference_display::display::DisplaySetup;
use oa_regional_session::operator::{centre_into_native, console_scope_size, key_ascii};
use oa_regional_session::scale_load::LoadVariant;
use oa_regional_session::scale_run::{centre_for, profile_for};
use std::os::fd::RawFd;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Instant, UNIX_EPOCH};

/// How long one pass waits for a key or a word of the engine.
const WAIT_MS: u32 = 25;

const USAGE: &str = "usage: oa-display-screen --engine SOCKET [--also SOCKET] --snapshot FILE --drm CARD --tty TTY --connector ID --input-device EVENT [--display NUMBER] [--variant NAME]";

// A7.2: cold struct, size guard waived; one per process.
struct Options {
    engine: PathBuf,
    /// The second engine's path, when two serve one airspace.
    also: Option<PathBuf>,
    /// The airspace snapshot the engine runs on.
    snapshot: PathBuf,
    drm: String,
    tty: String,
    connector: u32,
    input_device: String,
    display: u32,
    variant: LoadVariant,
}

fn options(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    let (mut engine, mut drm, mut tty, mut input_device) = (None, None, None, None);
    let (mut snapshot, mut also) = (None, None);
    let (mut connector, mut display, mut variant) = (None, 1, LoadVariant::Conus);
    while let Some(flag) = args.next() {
        let value = args.next().ok_or(USAGE)?;
        let number = || value.parse::<u32>().map_err(|_| format!("{flag}: {USAGE}"));
        match flag.as_str() {
            "--engine" => engine = Some(PathBuf::from(value)),
            "--also" => also = Some(PathBuf::from(value)),
            "--snapshot" => snapshot = Some(PathBuf::from(value)),
            "--drm" => drm = Some(value),
            "--tty" => tty = Some(value),
            "--input-device" => input_device = Some(value),
            "--connector" => connector = Some(number()?),
            "--display" => display = number()?,
            "--variant" => variant = LoadVariant::parse(&value).ok_or(USAGE)?,
            _ => return Err(USAGE.into()),
        }
    }
    Ok(Options {
        engine: engine.ok_or(USAGE)?,
        also,
        snapshot: snapshot.ok_or(USAGE)?,
        drm: drm.ok_or(USAGE)?,
        tty: tty.ok_or(USAGE)?,
        connector: connector.ok_or(USAGE)?,
        input_device: input_device.ok_or(USAGE)?,
        display,
        variant,
    })
}

fn main() -> ExitCode {
    let ended = options(std::env::args().skip(1)).and_then(|options| {
        // The terminal first, while the process has done nothing else.
        let kms = open_kms(&options.drm, &options.tty, options.connector)
            .map_err(|e| format!("KMS open: {e:?}"))?;
        run(kms, &options)
    });
    match ended {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("oa-display-screen: {why}");
            ExitCode::from(1)
        }
    }
}

/// Shows the engine's frames until QUIT, and gives the terminal back whatever ends it.
fn run(mut kms: KmsDisplay, options: &Options) -> Result<(), String> {
    let worked = work(&mut kms, options);
    let closed = kms.close().map_err(|e| format!("KMS close: {e:?}"));
    worked.and(closed)
}

/// The display's connection, picture and entries, for a screen of `native` pixels.
fn desk(options: &Options, native: (u32, u32)) -> Result<Desk, String> {
    let snapshot = oa_sealed::read(&options.snapshot)
        .map_err(|e| format!("{}: {e}", options.snapshot.display()))?;
    let mut profile = profile_for(true).surveillance.scope();
    (profile.frame_width, profile.frame_height) = console_scope_size(None, native)?;
    let setup = DisplaySetup {
        snapshot: &snapshot,
        view: centre_for(options.variant).view(),
        profile,
        msaw_marker_budget: 0,
    };
    let screen = Screen::new(&setup, options.display)?;
    let since = UNIX_EPOCH.elapsed();
    let since = since.map_err(|_| "the wall clock is before 1970; set it")?;
    let wall_ms = u64::try_from(since.as_millis()).map_err(|_| "wall clock")?;
    let entries = Entries::new(options.display, wall_ms)?;
    let start = Instant::now();
    Ok(Desk::new(
        Paths::new(&options.engine, options.also.as_deref()),
        options.display,
        screen,
        entries,
        start,
    ))
}

/// The keyboard, read into the keys a display knows.
struct Keys {
    device: EvdevInput,
    shift: bool,
}

impl Keys {
    fn open(path: &str) -> Result<Self, String> {
        let device = open_evdev(path).map_err(|e| format!("evdev open: {e:?}"))?;
        let mut keys = Self {
            device,
            shift: false,
        };
        keys.resync()?;
        Ok(keys)
    }

    /// Lets go of what was typed before now.
    fn resync(&mut self) -> Result<(), String> {
        self.shift = false;
        let state = self.device.resynchronize(1024, 1000);
        state.map(drop).map_err(|e| format!("input: {e:?}"))
    }

    /// The next key, or none after the wait or when `wake` can be read. Records that were lost clear the
    /// line: what was typed is not known.
    fn next(&mut self, wake: Option<RawFd>) -> Result<Option<Key>, String> {
        let read = match wake {
            Some(fd) => self.device.read_record_or_wake(WAIT_MS, fd),
            None => self.device.read_record(WAIT_MS),
        };
        let record = match read {
            Ok(record) => record,
            Err(InputDeviceError::Timeout | InputDeviceError::Woken) => return Ok(None),
            Err(why) => {
                return Err(format!(
                    "the keyboard is lost: {why:?}; REPORT TO TECHNICIAN"
                ))
            }
        };
        if record.kind == InputRecordKind::SyncLost {
            self.resync()?;
            return Ok(Some(Key::Lost));
        }
        let event = record.event;
        if record.kind != InputRecordKind::Event || event.kind != EV_KEY {
            return Ok(None);
        }
        if matches!(event.code, 42 | 54) {
            self.shift = event.value != 0;
            return Ok(None);
        }
        if !input_event_is_action_press(event) {
            return Ok(None);
        }
        Ok(match event.code {
            1 => Some(Key::Escape),
            14 => Some(Key::Back),
            28 => Some(Key::Enter),
            _ => key_ascii(event, self.shift).map(Key::Typed),
        })
    }
}

/// Whether the terminal is this display's now. One that is not is waited on, so that the loop does not spin.
fn active(kms: &mut KmsDisplay) -> Result<bool, String> {
    let ours = kms.lifecycle() == KmsLifecycle::Active;
    let state = kms.service_vt(if ours { 0 } else { WAIT_MS });
    let state = state.map_err(|e| format!("VT: {e:?}"))?;
    if kms.must_terminate_owner() {
        return Err("the terminal could not be switched; REPORT TO TECHNICIAN".into());
    }
    Ok(state == KmsLifecycle::Active)
}

fn work(kms: &mut KmsDisplay, options: &Options) -> Result<(), String> {
    let (width, height) = kms.dimensions();
    let mut desk = desk(options, (width, height))?;
    let mut keys = Keys::open(&options.input_device)?;
    let bytes = usize::try_from(u64::from(width) * u64::from(height) * 4);
    let mut buffer = vec![0; bytes.map_err(|_| "native buffer size")?];
    kms.start().map_err(|e| format!("KMS start: {e:?}"))?;
    let mut away = false;
    loop {
        let ours = active(kms)?;
        desk.look(Instant::now());
        if !ours {
            away = true;
            continue;
        }
        if std::mem::take(&mut away) {
            // What was typed at another user's screen is no entry.
            keys.resync()?;
            desk.repaint();
        }
        let size = desk.size();
        if let Some(pixels) = desk.paint(Instant::now())? {
            centre_into_native(pixels, size, &mut buffer, width, height)?;
            let presented = kms.present(PixelFrame {
                pixels: &buffer,
                width,
                height,
                stride: width * 4,
            });
            match presented {
                Ok(()) => desk.shown(Instant::now())?,
                Err(KmsError::InactiveVt | KmsError::InvalidLifecycle) if !active(kms)? => {
                    away = true;
                    continue;
                }
                Err(why) => return Err(format!("KMS present: {why:?}")),
            }
        }
        let key = keys.next(desk.raw_fd())?;
        // A key read while the terminal went to another user is not this display's.
        if !active(kms)? {
            away = true;
            continue;
        }
        if let Some(key) = key {
            if desk.key(key, Instant::now())? {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    // REQ: OA-DIF-065
    #[test]
    fn the_second_engines_path_is_read_and_without_it_there_is_one() {
        let args = "--engine a --snapshot s --drm d --tty t --connector 1 --input-device e";
        let read = |more: &str| {
            let all = format!("{args} {more}");
            options(all.split_whitespace().map(str::to_owned)).unwrap()
        };
        assert_eq!(read("").also, None);
        let two = read("--also b");
        assert_eq!(two.engine, PathBuf::from("a"));
        assert_eq!(two.also, Some(PathBuf::from("b")));
    }
}
