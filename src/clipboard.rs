use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const MAX_CLIPBOARD_ENTRIES: usize = 4;
const MAX_ITEM_CHARS: usize = 1000;
const WATCH_RESTART_DELAY_MS: u64 = 1500;

fn is_valid_text(s: &str) -> bool {
    let trimmed = s.trim();
    if trimmed.is_empty() || trimmed.len() > 30000 {
        return false;
    }
    let bytes = trimmed.as_bytes();
    if bytes.starts_with(b"\x89PNG")
        || trimmed.starts_with("\u{FFFD}PNG")
        || bytes.starts_with(b"\xFF\xD8\xFF")
        || bytes.starts_with(b"%PDF")
        || bytes.starts_with(b"\x7fELF")
    {
        return false;
    }
    if trimmed.contains('\0') {
        return false;
    }
    true
}

fn sanitize_item(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() > MAX_ITEM_CHARS {
        trimmed.chars().take(MAX_ITEM_CHARS).collect()
    } else {
        trimmed.to_string()
    }
}

pub struct ClipboardManager {
    entries: Arc<Mutex<VecDeque<String>>>,
    running: Arc<AtomicBool>,
    #[cfg(test)]
    state_file: PathBuf,
}

impl Drop for ClipboardManager {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
    }
}

impl ClipboardManager {
    pub fn new(enabled: bool) -> Self {
        let state_dir = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("."))
                    .join(".local/state")
            })
            .join("t2-touchbar-ultra");
        let _ = fs::create_dir_all(&state_dir);
        let state_file = state_dir.join("clipboard_history.json");

        let mut initial_entries = VecDeque::new();
        if enabled
            && let Ok(content) = fs::read_to_string(&state_file)
            && let Ok(loaded) = serde_json::from_str::<Vec<String>>(&content)
        {
            for item in loaded {
                if is_valid_text(&item) {
                    let clean = sanitize_item(&item);
                    if !initial_entries.contains(&clean) {
                        initial_entries.push_back(clean);
                        if initial_entries.len() >= MAX_CLIPBOARD_ENTRIES {
                            break;
                        }
                    }
                }
            }
        }

        let entries = Arc::new(Mutex::new(initial_entries));
        let running = Arc::new(AtomicBool::new(enabled));
        let manager = Self {
            entries: Arc::clone(&entries),
            running: Arc::clone(&running),
            #[cfg(test)]
            state_file: state_file.clone(),
        };

        if enabled {
            // Event-driven watcher via `wl-paste --watch` (0% idle CPU, zero polling forks).
            let thread_entries = Arc::clone(&entries);
            let thread_running = Arc::clone(&running);
            let thread_file = state_file;
            thread::Builder::new()
                .name("clipboard-watcher".into())
                .spawn(move || {
                    let mut last_seen = {
                        let guard = thread_entries
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        guard.front().cloned().unwrap_or_default()
                    };

                    while thread_running.load(Ordering::Relaxed) {
                        let mut child = match Command::new("wl-paste")
                            .args([
                                "-t",
                                "text",
                                "--no-newline",
                                "--watch",
                                "sh",
                                "-c",
                                "head -c 32768; printf '\\0'",
                            ])
                            .stdout(Stdio::piped())
                            .stderr(Stdio::null())
                            .spawn()
                        {
                            Ok(c) => c,
                            Err(_) => {
                                thread::sleep(Duration::from_millis(WATCH_RESTART_DELAY_MS));
                                continue;
                            }
                        };

                        if let Some(stdout) = child.stdout.take() {
                            let mut reader = BufReader::new(stdout);
                            let mut chunk = Vec::with_capacity(1024);
                            loop {
                                chunk.clear();
                                match reader.read_until(0, &mut chunk) {
                                    Ok(0) | Err(_) => break,
                                    Ok(_) => {
                                        if !thread_running.load(Ordering::Relaxed) {
                                            break;
                                        }
                                        if chunk.last() == Some(&0) {
                                            chunk.pop();
                                        }
                                        let raw = String::from_utf8_lossy(&chunk);
                                        if is_valid_text(&raw) {
                                            let clean = sanitize_item(&raw);
                                            if clean != last_seen {
                                                last_seen = clean.clone();
                                                let to_save = {
                                                    let mut guard = thread_entries
                                                        .lock()
                                                        .unwrap_or_else(|e| e.into_inner());
                                                    guard.retain(|item| item != &clean);
                                                    guard.push_front(clean);
                                                    while guard.len() > MAX_CLIPBOARD_ENTRIES {
                                                        guard.pop_back();
                                                    }
                                                    guard.iter().cloned().collect::<Vec<_>>()
                                                };
                                                if let Ok(json) = serde_json::to_string_pretty(&to_save) {
                                                    let tmp = thread_file.with_extension("json.tmp");
                                                    if fs::write(&tmp, json).is_ok() {
                                                        let _ = fs::rename(&tmp, &thread_file);
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        let _ = child.kill();
                        let _ = child.wait();
                        if !thread_running.load(Ordering::Relaxed) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(WATCH_RESTART_DELAY_MS));
                    }
                })
                .expect("spawn clipboard watcher thread");
        }

        manager
    }

    pub fn get_entries(&self) -> Vec<String> {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.iter().cloned().collect()
    }

    pub fn has_items(&self) -> bool {
        !self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }

    pub fn items(&self) -> Vec<String> {
        self.get_entries()
    }

    #[cfg(test)]
    pub fn add_entry(&self, text: &str) {
        if !is_valid_text(text) {
            return;
        }
        let clean = sanitize_item(text);
        let to_save = {
            let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            guard.retain(|item| item != &clean);
            guard.push_front(clean);
            while guard.len() > MAX_CLIPBOARD_ENTRIES {
                guard.pop_back();
            }
            guard.iter().cloned().collect::<Vec<_>>()
        };
        if let Ok(json) = serde_json::to_string_pretty(&to_save) {
            let _ = fs::write(&self.state_file, json);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_clipboard_add_and_dedup() {
        let dir = std::env::temp_dir().join(format!("test_clip_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let file = dir.join("history.json");

        let manager = ClipboardManager {
            entries: Arc::new(Mutex::new(VecDeque::new())),
            running: Arc::new(AtomicBool::new(false)),
            state_file: file.clone(),
        };

        manager.add_entry("first item");
        manager.add_entry("second item");
        manager.add_entry("first item"); // Should move to front

        let list = manager.get_entries();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0], "first item");
        assert_eq!(list[1], "second item");

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn test_clipboard_max_four_entries() {
        let dir = std::env::temp_dir().join(format!("test_clip_cap_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let file = dir.join("history.json");

        let manager = ClipboardManager {
            entries: Arc::new(Mutex::new(VecDeque::new())),
            running: Arc::new(AtomicBool::new(false)),
            state_file: file,
        };

        for i in 1..=6 {
            manager.add_entry(&format!("item-{i}"));
        }

        let list = manager.get_entries();
        assert_eq!(list.len(), 4);
        assert_eq!(list, vec!["item-6", "item-5", "item-4", "item-3"]);

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn test_clipboard_binary_filtering_and_sanitizing() {
        assert!(!is_valid_text(""));
        assert!(!is_valid_text("   \n\t  "));
        assert!(!is_valid_text("\x7fELF\x02\x01\x01"));
        assert!(!is_valid_text("%PDF-1.4\n"));
        assert!(!is_valid_text("hello\0world"));
        let binary_png = String::from_utf8_lossy(b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR");
        assert!(!is_valid_text(&binary_png));

        let valid_text = "https://github.com/torvalds/linux";
        assert!(is_valid_text(valid_text));

        let huge_str = "a".repeat(5000);
        let sanitized = sanitize_item(&huge_str);
        assert_eq!(sanitized.chars().count(), MAX_ITEM_CHARS);
    }
}
