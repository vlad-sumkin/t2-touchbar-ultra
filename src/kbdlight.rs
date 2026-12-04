// SPDX-License-Identifier: GPL-3.0-or-later

//! Keyboard backlight level, so the Touch Bar glyphs can match the keys.

use std::{
    fs,
    io::Write,
    os::unix::net::UnixStream,
    path::PathBuf,
    sync::{Mutex, OnceLock, mpsc},
    thread,
    time::Duration,
};

use anyhow::{Context, Result};
use zbus::blocking::{Connection, MessageIterator, Proxy, connection::Builder};
use zbus::{MatchRule, message::Type};

/// Keys never get darker than this share of full intensity, so the bar stays
/// readable while the keyboard backlight is off. Default minimum is 64%.
const DISPLAY_GAMMA: f32 = 2.2;
const DBUS_TIMEOUT: Duration = Duration::from_millis(250);

static LED_INFO: OnceLock<Option<(PathBuf, f32)>> = OnceLock::new();
static SYSTEM_BUS: OnceLock<Mutex<Option<Connection>>> = OnceLock::new();
static SET_WORKER: OnceLock<mpsc::Sender<u32>> = OnceLock::new();

fn cached_led_info() -> Option<&'static (PathBuf, f32)> {
    LED_INFO
        .get_or_init(|| {
            let dir = find_led()?;
            let max: f32 = fs::read_to_string(dir.join("max_brightness"))
                .ok()?
                .trim()
                .parse()
                .ok()?;
            (max > 0.0).then_some((dir.join("brightness"), max))
        })
        .as_ref()
}

fn with_system_bus<T>(f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    let slot = SYSTEM_BUS.get_or_init(|| Mutex::new(None));
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        let conn = Builder::system()
            .context("configure system bus")?
            .method_timeout(DBUS_TIMEOUT)
            .build()
            .context("connect to the system bus")?;
        *guard = Some(conn);
    }
    let res = f(guard.as_ref().expect("just initialized"));
    if res.is_err() {
        *guard = None;
    }
    res
}

/// Glyph intensity in percent of the configured key color. The LED output is
/// linear, the panel follows a gamma curve, so the share is gamma-encoded.
pub fn key_level(minimum_brightness: u32) -> Option<u32> {
    let (brightness_path, max) = cached_led_info()?;
    let current: f32 = fs::read_to_string(brightness_path).ok()?.trim().parse().ok()?;
    let luminance = (current / *max).clamp(0.0, 1.0);
    let level = (luminance.powf(1.0 / DISPLAY_GAMMA) * 100.0).round() as u32;
    Some(level.clamp(minimum_brightness.min(100), 100))
}

/// Fast sysfs read of current keyboard backlight (falls back to UPower D-Bus).
pub fn brightness() -> Result<u32> {
    if let Some((brightness_path, _)) = cached_led_info()
        && let Ok(text) = fs::read_to_string(brightness_path)
        && let Ok(val) = text.trim().parse::<u32>()
    {
        return Ok(val);
    }
    with_system_bus(|connection| {
        let proxy = Proxy::new(
            connection,
            "org.freedesktop.UPower",
            "/org/freedesktop/UPower/KbdBacklight",
            "org.freedesktop.UPower.KbdBacklight",
        )?;
        let brightness: i32 = proxy.call("GetBrightness", &())?;
        u32::try_from(brightness).context("UPower returned a negative keyboard brightness")
    })
}

pub fn maximum_brightness() -> Result<u32> {
    if let Some((_, max)) = cached_led_info() {
        return Ok(max.round() as u32);
    }
    with_system_bus(|connection| {
        let proxy = Proxy::new(
            connection,
            "org.freedesktop.UPower",
            "/org/freedesktop/UPower/KbdBacklight",
            "org.freedesktop.UPower.KbdBacklight",
        )?;
        let maximum: i32 = proxy.call("GetMaxBrightness", &())?;
        u32::try_from(maximum).context("UPower returned a negative maximum keyboard brightness")
    })
}

/// Non-blocking keyboard brightness update coalesced on a dedicated UPower worker
/// with a single persistent D-Bus connection (eliminates main-thread fade stalls).
pub fn set_brightness_async(brightness: u32) {
    let tx = SET_WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<u32>();
        let _ = thread::Builder::new()
            .name("kbd-backlight-set".to_owned())
            .spawn(move || {
                let mut conn: Option<Connection> = None;
                while let Ok(mut target) = rx.recv() {
                    while let Ok(newer) = rx.try_recv() {
                        target = newer;
                    }
                    if conn.is_none() {
                        conn = Builder::system()
                            .ok()
                            .and_then(|b| b.method_timeout(DBUS_TIMEOUT).build().ok());
                    }
                    if let Some(c) = conn.as_ref()
                        && let Ok(val) = i32::try_from(target)
                    {
                        let res: Result<()> = (|| {
                            let proxy = Proxy::new(
                                c,
                                "org.freedesktop.UPower",
                                "/org/freedesktop/UPower/KbdBacklight",
                                "org.freedesktop.UPower.KbdBacklight",
                            )?;
                            let _: () = proxy.call("SetBrightness", &(val))?;
                            Ok(())
                        })();
                        if res.is_err() {
                            conn = None;
                        }
                    }
                }
            });
        tx
    });
    let _ = tx.send(brightness);
}

pub fn set_brightness(brightness: u32) -> Result<()> {
    with_system_bus(|connection| {
        let proxy = Proxy::new(
            connection,
            "org.freedesktop.UPower",
            "/org/freedesktop/UPower/KbdBacklight",
            "org.freedesktop.UPower.KbdBacklight",
        )?;
        let brightness = i32::try_from(brightness).context("keyboard brightness is too large")?;
        let _: () = proxy.call("SetBrightness", &(brightness))?;
        Ok(())
    })
}

fn find_led() -> Option<PathBuf> {
    fs::read_dir("/sys/class/leds")
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with("kbd_backlight"))
        })
}

/// Wakes the main loop whenever UPower reports a keyboard backlight change.
pub fn watch() -> Result<UnixStream> {
    let (mut wake_writer, wake_reader) = UnixStream::pair()?;
    wake_writer.set_nonblocking(true)?;
    thread::Builder::new()
        .name("kbd-backlight-signals".to_owned())
        .spawn(move || {
            let mut reported = false;
            loop {
                match listen(&mut wake_writer) {
                    Ok(()) => break,
                    Err(error) => {
                        if !reported {
                            eprintln!("t2-touchbar-ultra: keyboard backlight listener: {error:#}");
                            reported = true;
                        }
                        thread::sleep(Duration::from_secs(30));
                    }
                }
            }
        })?;
    Ok(wake_reader)
}

fn listen(wake: &mut UnixStream) -> Result<()> {
    let connection = Connection::system().context("connect system bus")?;
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender("org.freedesktop.UPower")?
        .path("/org/freedesktop/UPower/KbdBacklight")?
        .interface("org.freedesktop.UPower.KbdBacklight")?
        .member("BrightnessChanged")?
        .build();
    let iterator = MessageIterator::for_match_rule(rule, &connection, None)?;
    for message in iterator {
        message?;
        if let Err(e) = wake.write_all(&[1]) {
            if e.kind() == std::io::ErrorKind::BrokenPipe {
                return Ok(());
            }
        }
    }
    Err(anyhow::anyhow!("system bus iterator ended"))
}
