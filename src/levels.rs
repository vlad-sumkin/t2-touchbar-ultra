// SPDX-License-Identifier: GPL-3.0-or-later

//! Current volume and display brightness for the swipe feedback. The daemon
//! only sends keys. The desktop applies them, so these are read back.

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc, OnceLock,
    },
    thread,
    time::Duration,
};

use anyhow::Result;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LevelKind {
    Volume,
    Brightness,
}

#[derive(Clone, Copy, Debug)]
pub enum LevelJob {
    Read(LevelKind),
    Adjust(LevelKind, i32),
}

/// Reads levels on a worker thread: `wpctl` takes 10-20 ms, which would
/// otherwise stall touch handling in the middle of a swipe.
pub struct Reader {
    requests: Sender<LevelJob>,
    results: Receiver<(LevelKind, Level)>,
    pending_adjusts: Arc<AtomicUsize>,
    running: Arc<AtomicBool>,
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
    }
}

impl Reader {
    /// Returns the reader and a socket that becomes readable with results.
    pub fn spawn() -> Result<(Self, UnixStream)> {
        let (requests, jobs) = mpsc::channel::<LevelJob>();
        let (done, results) = mpsc::channel();
        let (mut wake_writer, wake_reader) = UnixStream::pair()?;
        let running = Arc::new(AtomicBool::new(true));
        let pending_adjusts = Arc::new(AtomicUsize::new(0));

        // Dedicated coalescing OSD thread so noctalia OSD notifications never
        // stall brightness/volume adjustments and never leak zombie processes.
        let (osd_tx, osd_rx) = mpsc::channel::<u32>();
        let _ = thread::Builder::new()
            .name("level-osd".to_owned())
            .spawn(move || {
                while let Ok(mut pct) = osd_rx.recv() {
                    while let Ok(newer) = osd_rx.try_recv() {
                        pct = newer;
                    }
                    notify_brightness_osd(pct);
                }
            });

        // Worker thread that fully coalesces queued Read and Adjust jobs so
        // interleaved Reads never fragment swipe adjustments into a backlog.
        let done_worker = done.clone();
        let pending_worker = Arc::clone(&pending_adjusts);
        thread::Builder::new()
            .name("level-reader".to_owned())
            .spawn(move || {
                // Initial read so levels are immediately populated on startup
                let init_vol = volume();
                let init_brt = brightness();
                let _ = done_worker.send((LevelKind::Volume, init_vol));
                let _ = done_worker.send((LevelKind::Brightness, init_brt));
                let _ = wake_writer.write_all(&[1]);

                while let Ok(first) = jobs.recv() {
                    let mut vol_delta: i32 = 0;
                    let mut brt_delta: i32 = 0;
                    let mut vol_adjust_count: usize = 0;
                    let mut brt_adjust_count: usize = 0;
                    let mut want_vol_read = false;
                    let mut want_brt_read = false;

                    let mut absorb = |job: LevelJob| match job {
                        LevelJob::Read(LevelKind::Volume) => want_vol_read = true,
                        LevelJob::Read(LevelKind::Brightness) => want_brt_read = true,
                        LevelJob::Adjust(LevelKind::Volume, s) => {
                            vol_delta += s;
                            vol_adjust_count += 1;
                        }
                        LevelJob::Adjust(LevelKind::Brightness, s) => {
                            brt_delta += s;
                            brt_adjust_count += 1;
                        }
                    };

                    absorb(first);
                    while let Ok(newer) = jobs.try_recv() {
                        absorb(newer);
                    }

                    let mut woke = false;
                    if vol_adjust_count > 0 {
                        if vol_delta != 0 {
                            perform_adjust(LevelKind::Volume, vol_delta);
                        }
                        pending_worker.fetch_sub(vol_adjust_count, Ordering::AcqRel);
                        let level = volume();
                        want_vol_read = false;
                        if done_worker.send((LevelKind::Volume, level)).is_err() {
                            return;
                        }
                        woke = true;
                    }

                    if brt_adjust_count > 0 {
                        if brt_delta != 0 {
                            perform_adjust(LevelKind::Brightness, brt_delta);
                        }
                        pending_worker.fetch_sub(brt_adjust_count, Ordering::AcqRel);
                        let level = brightness();
                        want_brt_read = false;
                        if let Some(pct) = level.percent {
                            let _ = osd_tx.send(pct);
                        }
                        if done_worker.send((LevelKind::Brightness, level)).is_err() {
                            return;
                        }
                        woke = true;
                    }

                    if want_vol_read {
                        let level = volume();
                        if done_worker.send((LevelKind::Volume, level)).is_err() {
                            return;
                        }
                        woke = true;
                    }

                    if want_brt_read {
                        let level = brightness();
                        if done_worker.send((LevelKind::Brightness, level)).is_err() {
                            return;
                        }
                        woke = true;
                    }

                    if woke {
                        let _ = wake_writer.write_all(&[1]);
                    }
                }
            })?;

        // Background monitor for Brightness changes
        let req_brt = requests.clone();
        let running_brt = Arc::clone(&running);
        thread::Builder::new()
            .name("brightness-watcher".to_owned())
            .spawn(move || {
                let mut last_percent = brightness().percent;
                while running_brt.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(500));
                    let current = brightness().percent;
                    if current != last_percent {
                        last_percent = current;
                        if req_brt.send(LevelJob::Read(LevelKind::Brightness)).is_err() {
                            break;
                        }
                    }
                }
            })?;

        // Background monitor for Volume changes via pactl subscribe (event-driven, 0% CPU)
        let req_vol = requests.clone();
        let running_vol = Arc::clone(&running);
        thread::Builder::new()
            .name("volume-watcher".to_owned())
            .spawn(move || {
                while running_vol.load(Ordering::Relaxed) {
                    let mut child = match Command::new("pactl")
                        .arg("subscribe")
                        .stdout(Stdio::piped())
                        .stderr(Stdio::null())
                        .spawn()
                    {
                        Ok(c) => c,
                        Err(_) => {
                            // If pactl is not available, fallback to slow poll
                            thread::sleep(Duration::from_secs(2));
                            let _ = req_vol.send(LevelJob::Read(LevelKind::Volume));
                            continue;
                        }
                    };

                    if let Some(stdout) = child.stdout.take() {
                        let reader = BufReader::new(stdout);
                        for line in reader.lines().map_while(Result::ok) {
                            if !running_vol.load(Ordering::Relaxed) {
                                break;
                            }
                            if (line.contains("sink") || line.contains("server"))
                                && req_vol.send(LevelJob::Read(LevelKind::Volume)).is_err()
                            {
                                break;
                            }
                        }
                    }

                    let _ = child.kill();
                    let _ = child.wait();
                    if !running_vol.load(Ordering::Relaxed) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(500));
                }
            })?;

        Ok((
            Self {
                requests,
                results,
                pending_adjusts,
                running,
            },
            wake_reader,
        ))
    }

    pub fn request(&self, kind: LevelKind) {
        let _ = self.requests.send(LevelJob::Read(kind));
    }

    pub fn adjust(&self, kind: LevelKind, steps: i32) {
        if steps == 0 {
            return;
        }
        self.pending_adjusts.fetch_add(1, Ordering::AcqRel);
        if self.requests.send(LevelJob::Adjust(kind, steps)).is_err() {
            self.pending_adjusts.fetch_sub(1, Ordering::AcqRel);
        }
    }

    pub fn has_pending_adjust(&self) -> bool {
        self.pending_adjusts.load(Ordering::Acquire) > 0
    }

    pub fn results(&self) -> impl Iterator<Item = (LevelKind, Level)> + '_ {
        self.results.try_iter()
    }
}

fn perform_adjust(kind: LevelKind, steps: i32) {
    if steps == 0 {
        return;
    }
    let abs_steps = steps.unsigned_abs();
    match kind {
        LevelKind::Volume => {
            let action = if steps > 0 { "volume-up" } else { "volume-down" };
            let ok = Command::new("noctalia")
                .args(["msg", action, &abs_steps.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if !ok {
                let sign = if steps > 0 { "+" } else { "-" };
                let percent_arg = format!("{}%{}", abs_steps, sign);
                let _ = Command::new("wpctl")
                    .args(["set-volume", "-l", "1.5", "@DEFAULT_AUDIO_SINK@", &percent_arg])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
        LevelKind::Brightness => {
            let action = if steps > 0 { "brightness-up" } else { "brightness-down" };
            let ok = Command::new("noctalia")
                .args(["msg", action, "eDP-1", &abs_steps.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if !ok {
                let sign = if steps > 0 { "+" } else { "-" };
                let percent_arg = format!("{}%{}", abs_steps, sign);
                let _ = Command::new("brightnessctl")
                    .args(["--device=gmux_backlight", "set", &percent_arg])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
    }
}

fn notify_brightness_osd(pct: u32) {
    let icon = if pct < 40 { "brightness-low" } else { "brightness-high" };
    let progress = (pct as f64 / 100.0).clamp(0.0, 1.0);
    let json = format!(
        r#"{{"icon":"{}","value":"{}%","progress":{:.2}}}"#,
        icon, pct, progress
    );
    let _ = Command::new("noctalia")
        .args(["msg", "osd-show", &json])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = Command::new("noctalia")
        .args(["msg", "brightness-osd", &format!("{pct}%")])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Level {
    pub percent: Option<u32>,
    pub muted: bool,
}

pub fn volume() -> Level {
    Command::new("wpctl")
        .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map_or_else(Level::default, |text| parse_wpctl(&text))
}

fn parse_wpctl(text: &str) -> Level {
    let trimmed = text.trim();
    let percent = trimmed
        .strip_prefix("Volume:")
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|value| value.parse::<f64>().ok())
        .map(|value| (value * 100.0).round() as u32);
    Level {
        percent,
        muted: trimmed.contains("[MUTED]"),
    }
}

static BACKLIGHT_INFO: OnceLock<Option<(PathBuf, u64)>> = OnceLock::new();

fn find_backlight_info() -> Option<(PathBuf, u64)> {
    let dir = fs::read_dir("/sys/class/backlight")
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            name != "t2tb_backlight" && name != "appletb_backlight"
        })
        .filter_map(|path| Some((type_rank(&read(&path, "type")?)?, path)))
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, path)| path)?;
    let max: u64 = read(&dir, "max_brightness")?.parse().ok()?;
    (max > 0).then_some((dir.join("brightness"), max))
}

/// The display backlight, chosen like desktops do: firmware before platform
/// before raw, never one of the Touch Bar's own controllers.
pub fn brightness() -> Level {
    let info = BACKLIGHT_INFO.get_or_init(find_backlight_info);
    let percent = info.as_ref().and_then(|(brightness_path, max)| {
        let current: u64 = fs::read_to_string(brightness_path).ok()?.trim().parse().ok()?;
        Some(((current * 100 + *max / 2) / *max) as u32)
    });
    Level {
        percent,
        muted: false,
    }
}

fn type_rank(kind: &str) -> Option<u8> {
    match kind {
        "firmware" => Some(0),
        "platform" => Some(1),
        "raw" => Some(2),
        _ => None,
    }
}

fn read(dir: &Path, name: &str) -> Option<String> {
    fs::read_to_string(dir.join(name))
        .ok()
        .map(|value| value.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wpctl_output_is_parsed() {
        assert_eq!(
            parse_wpctl("Volume: 0.36\n"),
            Level {
                percent: Some(36),
                muted: false
            }
        );
        assert_eq!(
            parse_wpctl("Volume: 1.20 [MUTED]\n"),
            Level {
                percent: Some(120),
                muted: true
            }
        );
        assert_eq!(parse_wpctl("garbage"), Level::default());
    }
}
