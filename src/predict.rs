// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::Write,
    os::unix::net::UnixStream,
    sync::mpsc,
    thread,
    time::Duration,
};

use input_linux::Key;

const MAX_CANDIDATES: usize = 6;
const MAX_CACHE_ENTRIES: usize = 512;
const WORKER_DEBOUNCE_MS: u64 = 45;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CacheKey {
    lang: &'static str,
    is_next_word: bool,
    query: String,
}

pub struct WorkerRequest {
    pub query: String,
    pub is_next_word: bool,
    pub prev_word: String,
    pub lang: &'static str,
}

pub struct WorkerResponse {
    pub query: String,
    pub is_next_word: bool,
    pub prev_word: String,
    pub lang: &'static str,
    pub candidates: Vec<String>,
}

/// Pure online predictive typing engine backed by a coalescing background worker
/// and a bounded in-memory LRU-like cache. Performs zero disk I/O or linear scans
/// on the main thread.
pub struct Predictor {
    worker_tx: mpsc::Sender<WorkerRequest>,
    worker_rx: mpsc::Receiver<WorkerResponse>,
    cache: HashMap<CacheKey, Vec<String>>,
    cache_order: VecDeque<CacheKey>,
    in_flight: HashSet<CacheKey>,
}

impl Predictor {
    pub fn new() -> (Self, UnixStream) {
        let (req_tx, req_rx) = mpsc::channel::<WorkerRequest>();
        let (resp_tx, resp_rx) = mpsc::channel::<WorkerResponse>();
        let (wake_reader, wake_writer) = UnixStream::pair().expect("create predict wake socket pair");

        thread::Builder::new()
            .name("t2-predict-worker".into())
            .spawn(move || {
                worker_loop(req_rx, resp_tx, wake_writer);
            })
            .expect("spawn predict worker thread");

        (
            Self {
                worker_tx: req_tx,
                worker_rx: resp_rx,
                cache: HashMap::with_capacity(64),
                cache_order: VecDeque::with_capacity(64),
                in_flight: HashSet::with_capacity(16),
            },
            wake_reader,
        )
    }

    fn insert_cache(&mut self, key: CacheKey, candidates: Vec<String>) {
        if !self.cache.contains_key(&key) {
            if self.cache_order.len() >= MAX_CACHE_ENTRIES
                && let Some(oldest) = self.cache_order.pop_front()
            {
                self.cache.remove(&oldest);
            }
            self.cache_order.push_back(key.clone());
        }
        self.cache.insert(key, candidates);
    }

    #[cfg(test)]
    pub fn seed_cache(&mut self, lang: &'static str, is_next_word: bool, query: &str, candidates: Vec<String>) {
        self.insert_cache(
            CacheKey {
                lang,
                is_next_word,
                query: query.to_lowercase(),
            },
            candidates,
        );
    }

    /// Process any online responses that arrived via background worker.
    pub fn poll_responses(&mut self) -> bool {
        let mut updated = false;
        while let Ok(resp) = self.worker_rx.try_recv() {
            let key = CacheKey {
                lang: resp.lang,
                is_next_word: resp.is_next_word,
                query: if resp.is_next_word {
                    resp.prev_word
                } else {
                    resp.query
                },
            };
            self.in_flight.remove(&key);
            self.insert_cache(key, resp.candidates);
            updated = true;
        }
        updated
    }

    /// Returns whether an online lookup is currently pending for the given context.
    pub fn is_pending(&self, prefix: &str, prev_word: Option<&str>, layout: &str) -> bool {
        let lang = if layout.trim().eq_ignore_ascii_case("RU") { "ru" } else { "en" };
        let prefix_clean = prefix.trim().to_lowercase();
        if prefix_clean.is_empty() {
            let Some(prev) = prev_word else { return false };
            let prev_clean = prev.trim().to_lowercase();
            if prev_clean.is_empty() {
                return false;
            }
            self.in_flight.contains(&CacheKey {
                lang,
                is_next_word: true,
                query: prev_clean,
            })
        } else {
            self.in_flight.contains(&CacheKey {
                lang,
                is_next_word: false,
                query: prefix_clean,
            })
        }
    }

    /// Get online predictive suggestions for current typed prefix and previous word.
    /// Returns cached results immediately in O(1) and dispatches a coalesced async
    /// lookup when not yet cached.
    pub fn suggest(&mut self, prefix: &str, prev_word: Option<&str>, layout: &str) -> Vec<String> {
        let lang: &'static str = if layout.trim().eq_ignore_ascii_case("RU") {
            "ru"
        } else {
            "en"
        };
        let prefix_clean = prefix.trim().to_lowercase();

        if prefix_clean.is_empty() {
            let mut results = Vec::new();
            if let Some(prev) = prev_word {
                let prev_clean = prev.trim().to_lowercase();
                if !prev_clean.is_empty() {
                    let prev_word_norm = prev_clean
                        .trim_matches(|c: char| !c.is_alphabetic() && c != '-')
                        .to_string();
                    let key = CacheKey {
                        lang,
                        is_next_word: true,
                        query: prev_clean.clone(),
                    };
                    if let Some(cached) = self.cache.get(&key) {
                        results.extend(
                            cached
                                .iter()
                                .filter(|w| {
                                    let wl = w.trim().to_lowercase();
                                    wl != prev_clean
                                        && (prev_word_norm.is_empty() || wl != prev_word_norm)
                                })
                                .take(MAX_CANDIDATES)
                                .cloned(),
                        );
                    } else if self.in_flight.insert(key) {
                        let _ = self.worker_tx.send(WorkerRequest {
                            query: format!("{prev_clean} "),
                            is_next_word: true,
                            prev_word: prev_clean,
                            lang,
                        });
                    }
                }
            }

            let is_sentence_start = prev_word.is_some_and(|pw| {
                let trimmed = pw.trim_end();
                trimmed.ends_with('.') || trimmed.ends_with('!') || trimmed.ends_with('?')
            });
            if is_sentence_start {
                for word in &mut results {
                    capitalize_in_place(word);
                }
            }
            return results;
        }

        // Suggestions only activate after typing at least 3 letters
        if prefix_clean.chars().count() < 3 {
            return Vec::new();
        }

        let key = CacheKey {
            lang,
            is_next_word: false,
            query: prefix_clean.clone(),
        };
        let mut results = if let Some(cached) = self.cache.get(&key) {
            cached.iter().take(MAX_CANDIDATES).cloned().collect()
        } else {
            if self.in_flight.insert(key) {
                let _ = self.worker_tx.send(WorkerRequest {
                    query: prefix_clean.clone(),
                    is_next_word: false,
                    prev_word: prev_word.unwrap_or("").to_lowercase(),
                    lang,
                });
            }
            // Instant zero-flicker prefix filtering from any shorter cached online prefix
            let mut fallback = Vec::new();
            let mut shorter = prefix_clean.as_str();
            while let Some((idx, _)) = shorter.char_indices().next_back() {
                shorter = &shorter[..idx];
                if shorter.chars().count() < 3 {
                    break;
                }
                let prev_key = CacheKey {
                    lang,
                    is_next_word: false,
                    query: shorter.to_owned(),
                };
                if let Some(cached) = self.cache.get(&prev_key) {
                    for w in cached {
                        if w.starts_with(&prefix_clean) && !fallback.contains(w) {
                            fallback.push(w.clone());
                            if fallback.len() >= MAX_CANDIDATES {
                                break;
                            }
                        }
                    }
                    if !fallback.is_empty() {
                        break;
                    }
                }
            }
            fallback
        };

        // Adapt casing to match user's typed prefix (TitleCase or ALL CAPS)
        let is_title_case = prefix.chars().next().is_some_and(char::is_uppercase);
        let is_all_caps = !prefix.is_empty()
            && prefix.chars().all(|c| !c.is_alphabetic() || c.is_uppercase());

        if is_all_caps && prefix.chars().count() >= 2 {
            for w in &mut results {
                *w = w.to_uppercase();
            }
        } else if is_title_case {
            for w in &mut results {
                capitalize_in_place(w);
            }
        }

        results
    }
}

fn capitalize_in_place(word: &mut String) {
    let mut chars = word.chars();
    if let Some(first) = chars.next() {
        let mut out = String::with_capacity(word.len() + 2);
        for c in first.to_uppercase() {
            out.push(c);
        }
        out.push_str(chars.as_str());
        *word = out;
    }
}

/// Calculate Damerau-Levenshtein distance using a single flat buffer.
pub fn damerau_levenshtein(s1: &str, s2: &str) -> usize {
    let s1_chars: Vec<char> = s1.chars().collect();
    let s2_chars: Vec<char> = s2.chars().collect();
    let len1 = s1_chars.len();
    let len2 = s2_chars.len();

    if len1 == 0 {
        return len2;
    }
    if len2 == 0 {
        return len1;
    }

    let stride = len2 + 1;
    let mut d = vec![0usize; (len1 + 1) * stride];

    for i in 0..=len1 {
        d[i * stride] = i;
    }
    for j in 0..=len2 {
        d[j] = j;
    }

    for i in 1..=len1 {
        let row = i * stride;
        let prev_row = (i - 1) * stride;
        for j in 1..=len2 {
            let cost = usize::from(s1_chars[i - 1] != s2_chars[j - 1]);
            let mut val = (d[prev_row + j] + 1)
                .min(d[row + j - 1] + 1)
                .min(d[prev_row + j - 1] + cost);
            if i > 1
                && j > 1
                && s1_chars[i - 1] == s2_chars[j - 2]
                && s1_chars[i - 2] == s2_chars[j - 1]
            {
                val = val.min(d[(i - 2) * stride + j - 2] + cost);
            }
            d[row + j] = val;
        }
    }

    d[len1 * stride + len2]
}

/// Background loop that coalesces bursts of typing requests with a brief debounce
/// and performs online suggest queries without blocking the main thread.
fn worker_loop(
    rx: mpsc::Receiver<WorkerRequest>,
    tx: mpsc::Sender<WorkerResponse>,
    mut wake_writer: UnixStream,
) {
    let debounce = Duration::from_millis(WORKER_DEBOUNCE_MS);
    while let Ok(mut req) = rx.recv() {
        // Brief debounce + drain so rapid typing only queries the latest prefix.
        loop {
            match rx.recv_timeout(debounce) {
                Ok(newer) => req = newer,
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
        while let Ok(newer) = rx.try_recv() {
            req = newer;
        }

        let candidates = if req.is_next_word {
            fetch_online_next_words(&req.prev_word, req.lang)
        } else {
            fetch_online_completions(&req.query, req.lang)
        };

        if tx
            .send(WorkerResponse {
                query: req.query,
                is_next_word: req.is_next_word,
                prev_word: req.prev_word,
                lang: req.lang,
                candidates,
            })
            .is_err()
        {
            break;
        }
        let _ = wake_writer.write_all(&[1]);
    }
}

fn matches_lang_script(word: &str, lang: &str) -> bool {
    let mut has_alpha = false;
    for c in word.chars() {
        if c.is_alphabetic() {
            has_alpha = true;
            if lang == "ru" {
                if !('\u{0400}'..='\u{04FF}').contains(&c) {
                    return false;
                }
            } else if !c.is_ascii_alphabetic() {
                return false;
            }
        }
    }
    has_alpha
}

fn fetch_online_completions(prefix: &str, lang: &str) -> Vec<String> {
    if lang == "ru" {
        let mut words = fetch_yandex_completions(prefix, lang);
        if words.is_empty() {
            words = fetch_google_completions(prefix, lang);
        }
        words
    } else {
        let mut words = fetch_google_completions(prefix, lang);
        if words.is_empty() {
            words = fetch_yandex_completions(prefix, lang);
        }
        words
    }
}

fn fetch_yandex_completions(prefix: &str, lang: &str) -> Vec<String> {
    let url = format!(
        "https://suggest.yandex.ru/suggest-ya.cgi?part={}&v=4",
        url_encode(prefix)
    );
    let output = std::process::Command::new("curl")
        .args(["-s", "-A", "Mozilla/5.0", "--max-time", "2", &url])
        .output()
        .ok();

    let mut words = Vec::new();
    if let Some(out) = output
        && out.status.success()
        && let Ok(json_str) = String::from_utf8(out.stdout)
        && let Ok(data) = serde_json::from_str::<serde_json::Value>(&json_str)
    {
        let prefix_lower = prefix.to_lowercase();
        // Check "continue" field if present: e.g. prefix="геолок", continue="ация" -> "геолокация"
        if let Some(obj) = data.get(2).and_then(|v| v.as_object())
            && let Some(cont) = obj.get("continue").and_then(|v| v.as_str())
        {
            let full = format!("{}{}", prefix_lower, cont.to_lowercase());
            let clean = full.trim_matches(|c: char| !c.is_alphabetic() && c != '-').to_string();
            if clean.chars().count() >= 2 && matches_lang_script(&clean, lang) && !words.contains(&clean) {
                words.push(clean);
            }
        }

        if let Some(array) = data.get(1).and_then(|v| v.as_array()) {
            for item in array.iter().filter_map(|v| v.as_str()) {
                for part in item.split_whitespace() {
                    let clean = part.trim_matches(|c: char| !c.is_alphabetic() && c != '-').to_lowercase();
                    if clean.chars().count() >= 2 && matches_lang_script(&clean, lang) {
                        let c_sub: String = clean.chars().take(prefix_lower.chars().count()).collect();
                        let dist = damerau_levenshtein(&prefix_lower, &c_sub);
                        if clean.starts_with(&prefix_lower) || dist <= 2 {
                            if !words.contains(&clean) {
                                words.push(clean);
                                if words.len() >= MAX_CANDIDATES {
                                    return words;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    words
}

fn fetch_google_completions(prefix: &str, lang: &str) -> Vec<String> {
    let url = format!(
        "https://suggestqueries.google.com/complete/search?client=firefox&q={}&hl={}",
        url_encode(prefix),
        lang
    );
    let output = std::process::Command::new("curl")
        .args(["-s", "-A", "Mozilla/5.0", "--max-time", "2", &url])
        .output()
        .ok();

    let mut words = Vec::new();
    if let Some(out) = output
        && out.status.success()
        && let Ok(json_str) = String::from_utf8(out.stdout)
        && let Ok(data) = serde_json::from_str::<serde_json::Value>(&json_str)
        && let Some(array) = data.get(1).and_then(|v| v.as_array())
    {
        let prefix_lower = prefix.to_lowercase();
        for item in array.iter().filter_map(|v| v.as_str()) {
            for part in item.split_whitespace() {
                let clean = part.trim_matches(|c: char| !c.is_alphabetic() && c != '-').to_lowercase();
                if clean.chars().count() >= 2 && matches_lang_script(&clean, lang) {
                    let c_sub: String = clean.chars().take(prefix_lower.chars().count()).collect();
                    let dist = damerau_levenshtein(&prefix_lower, &c_sub);
                    if clean.starts_with(&prefix_lower) || dist <= 2 {
                        if !words.contains(&clean) {
                            words.push(clean);
                            if words.len() >= MAX_CANDIDATES {
                                return words;
                            }
                        }
                    }
                }
            }
        }
    }
    words
}

fn parse_next_word_suggestions(
    prev_word: &str,
    items: &[&str],
    continue_field: Option<&str>,
    lang: &str,
) -> Vec<String> {
    let prev_lower = prev_word.trim().to_lowercase();
    if prev_lower.is_empty() {
        return Vec::new();
    }
    let mut words = Vec::new();

    if let Some(cont) = continue_field
        && let Some(first_tok) = cont.split_whitespace().next()
    {
        let clean = first_tok
            .trim_matches(|c: char| !c.is_alphabetic() && c != '-')
            .to_lowercase();
        if clean.chars().count() >= 2
            && clean != prev_lower
            && matches_lang_script(&clean, lang)
            && !words.contains(&clean)
        {
            words.push(clean);
            if words.len() >= MAX_CANDIDATES {
                return words;
            }
        }
    }

    for item in items {
        let item_lower = item.to_lowercase();
        if let Some(after) = item_lower.strip_prefix(&prev_lower)
            && after.starts_with(char::is_whitespace)
            && let Some(first_tok) = after.split_whitespace().next()
        {
            let next_w = first_tok
                .trim_matches(|c: char| !c.is_alphabetic() && c != '-')
                .to_string();
            if next_w.chars().count() >= 2
                && next_w != prev_lower
                && matches_lang_script(&next_w, lang)
                && !words.contains(&next_w)
            {
                words.push(next_w);
                if words.len() >= MAX_CANDIDATES {
                    return words;
                }
            }
        }
    }

    words
}

fn fetch_online_next_words(prev_word: &str, lang: &str) -> Vec<String> {
    if lang == "ru" {
        let mut words = fetch_yandex_next_words(prev_word, lang);
        if words.is_empty() {
            words = fetch_google_next_words(prev_word, lang);
        }
        words
    } else {
        let mut words = fetch_google_next_words(prev_word, lang);
        if words.is_empty() {
            words = fetch_yandex_next_words(prev_word, lang);
        }
        words
    }
}

fn fetch_yandex_next_words(prev_word: &str, lang: &str) -> Vec<String> {
    let query = format!("{prev_word} ");
    let url = format!(
        "https://suggest.yandex.ru/suggest-ya.cgi?part={}&v=4",
        url_encode(&query)
    );
    let output = std::process::Command::new("curl")
        .args(["-s", "-A", "Mozilla/5.0", "--max-time", "2", &url])
        .output()
        .ok();

    if let Some(out) = output
        && out.status.success()
        && let Ok(json_str) = String::from_utf8(out.stdout)
        && let Ok(data) = serde_json::from_str::<serde_json::Value>(&json_str)
    {
        let continue_field = data
            .get(2)
            .and_then(|v| v.as_object())
            .and_then(|obj| obj.get("continue"))
            .and_then(|v| v.as_str());
        let items: Vec<&str> = data
            .get(1)
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default();
        return parse_next_word_suggestions(prev_word, &items, continue_field, lang);
    }
    Vec::new()
}

fn fetch_google_next_words(prev_word: &str, lang: &str) -> Vec<String> {
    let query = format!("{prev_word} ");
    let url = format!(
        "https://suggestqueries.google.com/complete/search?client=firefox&q={}&hl={}",
        url_encode(&query),
        lang
    );
    let output = std::process::Command::new("curl")
        .args(["-s", "-A", "Mozilla/5.0", "--max-time", "2", &url])
        .output()
        .ok();

    if let Some(out) = output
        && out.status.success()
        && let Ok(json_str) = String::from_utf8(out.stdout)
        && let Ok(data) = serde_json::from_str::<serde_json::Value>(&json_str)
        && let Some(array) = data.get(1).and_then(|v| v.as_array())
    {
        let items: Vec<&str> = array.iter().filter_map(|v| v.as_str()).collect();
        return parse_next_word_suggestions(prev_word, &items, None, lang);
    }
    Vec::new()
}

fn url_encode(s: &str) -> String {
    let mut encoded = String::new();
    for byte in s.as_bytes() {
        match *byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(*byte as char);
            }
            b' ' => encoded.push('+'),
            other => {
                encoded.push_str(&format!("%{:02X}", other));
            }
        }
    }
    encoded
}

/// Translate physical Key into character depending on layout (RU/EN) and Shift.
pub fn key_to_char(key: Key, is_ru: bool, is_shift: bool) -> Option<char> {
    if is_ru {
        let (lower, upper) = match key {
            Key::Q => ('й', 'Й'),
            Key::W => ('ц', 'Ц'),
            Key::E => ('у', 'У'),
            Key::R => ('к', 'К'),
            Key::T => ('е', 'Е'),
            Key::Y => ('н', 'Н'),
            Key::U => ('г', 'Г'),
            Key::I => ('ш', 'Ш'),
            Key::O => ('щ', 'Щ'),
            Key::P => ('з', 'З'),
            Key::LeftBrace => ('х', 'Х'),
            Key::RightBrace => ('ъ', 'Ъ'),
            Key::A => ('ф', 'Ф'),
            Key::S => ('ы', 'Ы'),
            Key::D => ('в', 'В'),
            Key::F => ('а', 'А'),
            Key::G => ('п', 'П'),
            Key::H => ('р', 'Р'),
            Key::J => ('о', 'О'),
            Key::K => ('л', 'Л'),
            Key::L => ('д', 'Д'),
            Key::Semicolon => ('ж', 'Ж'),
            Key::Apostrophe => ('э', 'Э'),
            Key::Z => ('я', 'Я'),
            Key::X => ('ч', 'Ч'),
            Key::C => ('с', 'С'),
            Key::V => ('м', 'М'),
            Key::B => ('и', 'И'),
            Key::N => ('т', 'Т'),
            Key::M => ('ь', 'Ь'),
            Key::Comma => ('б', 'Б'),
            Key::Dot => ('ю', 'Ю'),
            Key::Minus => ('-', '_'),
            Key::Equal => ('=', '+'),
            Key::Slash => ('.', ','),
            Key::Backslash => ('ё', 'Ё'),
            Key::Grave => ('<', '>'),
            Key::Num1 => ('1', '!'),
            Key::Num2 => ('2', '"'),
            Key::Num3 => ('3', '№'),
            Key::Num4 => ('4', '%'),
            Key::Num5 => ('5', ':'),
            Key::Num6 => ('6', ','),
            Key::Num7 => ('7', '.'),
            Key::Num8 => ('8', ';'),
            Key::Num9 => ('9', '('),
            Key::Num0 => ('0', ')'),
            _ => return None,
        };
        Some(if is_shift { upper } else { lower })
    } else {
        let (lower, upper) = match key {
            Key::A => ('a', 'A'),
            Key::B => ('b', 'B'),
            Key::C => ('c', 'C'),
            Key::D => ('d', 'D'),
            Key::E => ('e', 'E'),
            Key::F => ('f', 'F'),
            Key::G => ('g', 'G'),
            Key::H => ('h', 'H'),
            Key::I => ('i', 'I'),
            Key::J => ('j', 'J'),
            Key::K => ('k', 'K'),
            Key::L => ('l', 'L'),
            Key::M => ('m', 'M'),
            Key::N => ('n', 'N'),
            Key::O => ('o', 'O'),
            Key::P => ('p', 'P'),
            Key::Q => ('q', 'Q'),
            Key::R => ('r', 'R'),
            Key::S => ('s', 'S'),
            Key::T => ('t', 'T'),
            Key::U => ('u', 'U'),
            Key::V => ('v', 'V'),
            Key::W => ('w', 'W'),
            Key::X => ('x', 'X'),
            Key::Y => ('y', 'Y'),
            Key::Z => ('z', 'Z'),
            Key::Num1 => ('1', '!'),
            Key::Num2 => ('2', '@'),
            Key::Num3 => ('3', '#'),
            Key::Num4 => ('4', '$'),
            Key::Num5 => ('5', '%'),
            Key::Num6 => ('6', '^'),
            Key::Num7 => ('7', '&'),
            Key::Num8 => ('8', '*'),
            Key::Num9 => ('9', '('),
            Key::Num0 => ('0', ')'),
            Key::Minus => ('-', '_'),
            Key::Equal => ('=', '+'),
            Key::Grave => ('`', '~'),
            Key::LeftBrace => ('[', '{'),
            Key::RightBrace => (']', '}'),
            Key::Backslash => ('\\', '|'),
            Key::Semicolon => (';', ':'),
            Key::Apostrophe => ('\'', '"'),
            Key::Comma => (',', '<'),
            Key::Dot => ('.', '>'),
            Key::Slash => ('/', '?'),
            _ => return None,
        };
        Some(if is_shift { upper } else { lower })
    }
}

/// Convert Linux evdev key code to input_linux::Key for typing/control keys.
pub fn code_to_key(code: u32) -> Option<Key> {
    match code {
        1 => Some(Key::Esc),
        2 => Some(Key::Num1),
        3 => Some(Key::Num2),
        4 => Some(Key::Num3),
        5 => Some(Key::Num4),
        6 => Some(Key::Num5),
        7 => Some(Key::Num6),
        8 => Some(Key::Num7),
        9 => Some(Key::Num8),
        10 => Some(Key::Num9),
        11 => Some(Key::Num0),
        12 => Some(Key::Minus),
        13 => Some(Key::Equal),
        14 => Some(Key::Backspace),
        15 => Some(Key::Tab),
        16 => Some(Key::Q),
        17 => Some(Key::W),
        18 => Some(Key::E),
        19 => Some(Key::R),
        20 => Some(Key::T),
        21 => Some(Key::Y),
        22 => Some(Key::U),
        23 => Some(Key::I),
        24 => Some(Key::O),
        25 => Some(Key::P),
        26 => Some(Key::LeftBrace),
        27 => Some(Key::RightBrace),
        28 => Some(Key::Enter),
        30 => Some(Key::A),
        31 => Some(Key::S),
        32 => Some(Key::D),
        33 => Some(Key::F),
        34 => Some(Key::G),
        35 => Some(Key::H),
        36 => Some(Key::J),
        37 => Some(Key::K),
        38 => Some(Key::L),
        39 => Some(Key::Semicolon),
        40 => Some(Key::Apostrophe),
        41 => Some(Key::Grave),
        43 => Some(Key::Backslash),
        44 => Some(Key::Z),
        45 => Some(Key::X),
        46 => Some(Key::C),
        47 => Some(Key::V),
        48 => Some(Key::B),
        49 => Some(Key::N),
        50 => Some(Key::M),
        51 => Some(Key::Comma),
        52 => Some(Key::Dot),
        53 => Some(Key::Slash),
        57 => Some(Key::Space),
        58 => Some(Key::CapsLock),
        102 => Some(Key::Home),
        103 => Some(Key::Up),
        104 => Some(Key::PageUp),
        105 => Some(Key::Left),
        106 => Some(Key::Right),
        107 => Some(Key::End),
        108 => Some(Key::Down),
        109 => Some(Key::PageDown),
        111 => Some(Key::Delete),
        _ => None,
    }
}

pub fn is_word_char(ch: char) -> bool {
    ch.is_alphabetic() || ch == '-' || ch == '\''
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WordContext {
    pub current_prefix: String,
    pub word_start: usize,
    pub word_end: usize,
    pub previous_word: Option<String>,
}

/// Extract the word prefix, word bounds, and preceding word relative to the cursor position.
pub fn extract_context_at_cursor(chars: &[char], cursor_pos: usize) -> WordContext {
    let cursor_pos = cursor_pos.min(chars.len());

    let (word_start, word_end, is_in_word) = if cursor_pos > 0 && is_word_char(chars[cursor_pos - 1]) {
        let mut start = cursor_pos;
        while start > 0 && is_word_char(chars[start - 1]) {
            start -= 1;
        }
        let mut end = cursor_pos;
        while end < chars.len() && is_word_char(chars[end]) {
            end += 1;
        }
        (start, end, true)
    } else {
        (cursor_pos, cursor_pos, false)
    };

    let current_prefix = if is_in_word {
        chars[word_start..cursor_pos].iter().collect::<String>()
    } else {
        String::new()
    };

    let mut p = word_start;
    while p > 0 && !is_word_char(chars[p - 1]) {
        p -= 1;
    }
    let prev_end = p;
    while p > 0 && is_word_char(chars[p - 1]) {
        p -= 1;
    }
    let prev_start = p;
    let previous_word = if prev_end > prev_start {
        Some(chars[prev_start..prev_end].iter().collect::<String>())
    } else {
        None
    };

    WordContext {
        current_prefix,
        word_start,
        word_end,
        previous_word,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_predict_online_only_cache_and_prefix_filter() {
        let (mut predictor, _) = Predictor::new();

        // Prefixes under 3 letters must return empty suggestions without queuing
        assert!(predictor.suggest("п", None, "RU").is_empty());
        assert!(predictor.suggest("пр", None, "RU").is_empty());
        assert!(predictor.suggest("p", None, "EN").is_empty());
        assert!(predictor.suggest("pr", None, "EN").is_empty());

        // Populate online cache directly (no offline dict files exist)
        predictor.insert_cache(
            CacheKey {
                lang: "ru",
                is_next_word: false,
                query: "прив".into(),
            },
            vec!["привет".into(), "привычка".into(), "приветствие".into()],
        );
        let ru_res = predictor.suggest("прив", None, "RU");
        assert_eq!(ru_res, vec!["привет", "привычка", "приветствие"]);

        // Shorter-prefix cached fallback gives instant zero-flicker filtering for "приве"
        let narrowed = predictor.suggest("приве", None, "RU");
        assert_eq!(narrowed, vec!["привет", "приветствие"]);

        // Different layouts have independent cache keys
        assert!(predictor.suggest("прив", None, "EN").is_empty());
    }

    #[test]
    fn test_damerau_levenshtein() {
        assert_eq!(damerau_levenshtein("функцы", "функци"), 1);
        assert_eq!(damerau_levenshtein("геолокацыя", "геолокация"), 1);
        assert_eq!(damerau_levenshtein("функиця", "функция"), 1); // transposition
        assert_eq!(damerau_levenshtein("програма", "программа"), 1); // insertion
        assert_eq!(damerau_levenshtein("same", "same"), 0);
    }

    #[test]
    fn test_predict_next_words_online_cache() {
        let (mut predictor, _) = Predictor::new();
        predictor.insert_cache(
            CacheKey {
                lang: "ru",
                is_next_word: true,
                query: "привет".into(),
            },
            vec!["привет".into(), "как".into(), "всем".into()],
        );
        let ru_next = predictor.suggest("", Some("привет"), "RU");
        assert_eq!(ru_next, vec!["как", "всем"]);

        // Sentence start capitalizes online next words
        predictor.insert_cache(
            CacheKey {
                lang: "ru",
                is_next_word: true,
                query: "конец.".into(),
            },
            vec!["сегодня".into()],
        );
        let sentence_next = predictor.suggest("", Some("конец."), "RU");
        assert_eq!(sentence_next, vec!["Сегодня"]);
    }

    #[test]
    fn test_parse_next_word_suggestions_word_boundary_and_dedup() {
        let items = [
            "приветствие мир",
            "привет привет",
            "привет hello",
            "привет как дела",
            "привет друзья!",
        ];
        let ru = parse_next_word_suggestions("Привет", &items, Some("как дела"), "ru");
        assert_eq!(ru, vec!["как", "друзья"]);

        let en_items = [
            "hello world",
            "helloworld",
            "hello hello",
            "hello привет",
            "hello friend",
        ];
        let en = parse_next_word_suggestions("hello", &en_items, Some("there friend"), "en");
        assert_eq!(en, vec!["there", "world", "friend"]);
    }

    #[test]
    fn test_predict_casing_adaptation() {
        let (mut predictor, _) = Predictor::new();
        predictor.insert_cache(
            CacheKey {
                lang: "ru",
                is_next_word: false,
                query: "прив".into(),
            },
            vec!["привет".into()],
        );
        let title_res = predictor.suggest("Прив", None, "RU");
        assert_eq!(title_res, vec!["Привет"]);

        predictor.insert_cache(
            CacheKey {
                lang: "ru",
                is_next_word: false,
                query: "функц".into(),
            },
            vec!["функция".into()],
        );
        let caps_res = predictor.suggest("ФУНКЦ", None, "RU");
        assert_eq!(caps_res, vec!["ФУНКЦИЯ"]);
    }

    #[test]
    fn test_key_to_char_ru_en() {
        assert_eq!(key_to_char(Key::F, true, false), Some('а'));
        assert_eq!(key_to_char(Key::F, true, true), Some('А'));
        assert_eq!(key_to_char(Key::F, false, false), Some('f'));
        assert_eq!(key_to_char(Key::F, false, true), Some('F'));
        assert_eq!(key_to_char(Key::Q, true, false), Some('й'));
        assert_eq!(key_to_char(Key::Q, false, false), Some('q'));
        // Symbols & punctuation (Russian Macintosh)
        assert_eq!(key_to_char(Key::Num5, true, true), Some(':'));
        assert_eq!(key_to_char(Key::Num6, true, true), Some(','));
        assert_eq!(key_to_char(Key::Num7, true, true), Some('.'));
        assert_eq!(key_to_char(Key::Num8, true, true), Some(';'));
        assert_eq!(key_to_char(Key::Num9, true, true), Some('('));
        assert_eq!(key_to_char(Key::Num0, true, true), Some(')'));
        assert_eq!(key_to_char(Key::Backslash, true, false), Some('ё'));
        assert_eq!(key_to_char(Key::Equal, true, false), Some('='));
        assert_eq!(key_to_char(Key::Equal, true, true), Some('+'));
        assert_eq!(key_to_char(Key::Num9, false, true), Some('('));
        assert_eq!(key_to_char(Key::Num0, false, true), Some(')'));
        assert_eq!(key_to_char(Key::Dot, false, false), Some('.'));
        assert_eq!(key_to_char(Key::Comma, false, false), Some(','));
    }

    #[test]
    fn test_code_to_key() {
        assert_eq!(code_to_key(30), Some(Key::A));
        assert_eq!(code_to_key(57), Some(Key::Space));
        assert_eq!(code_to_key(14), Some(Key::Backspace));
        assert_eq!(code_to_key(1), Some(Key::Esc));
        assert_eq!(code_to_key(105), Some(Key::Left));
        assert_eq!(code_to_key(106), Some(Key::Right));
        assert_eq!(code_to_key(102), Some(Key::Home));
        assert_eq!(code_to_key(107), Some(Key::End));
        assert_eq!(code_to_key(111), Some(Key::Delete));
    }

    #[test]
    fn test_extract_context_at_cursor() {
        // "Привет, геолокация"
        let line: Vec<char> = "Привет, геолокация".chars().collect();

        // Cursor at the very end
        let ctx = extract_context_at_cursor(&line, line.len());
        assert_eq!(ctx.current_prefix, "геолокация");
        assert_eq!(ctx.word_start, 8);
        assert_eq!(ctx.word_end, 18);
        assert_eq!(ctx.previous_word, Some("Привет".to_string()));

        // Cursor in the middle: after 'к' in 'геолок' (index 14)
        let ctx = extract_context_at_cursor(&line, 14);
        assert_eq!(ctx.current_prefix, "геолок");
        assert_eq!(ctx.word_start, 8);
        assert_eq!(ctx.word_end, 18);
        assert_eq!(ctx.previous_word, Some("Привет".to_string()));

        // "Привет, " with cursor after space
        let line2: Vec<char> = "Привет, ".chars().collect();
        let ctx2 = extract_context_at_cursor(&line2, line2.len());
        assert_eq!(ctx2.current_prefix, "");
        assert_eq!(ctx2.previous_word, Some("Привет".to_string()));

        // Cursor directly before a word ("Привет, |мир") must not target or replace "мир"
        let line_before: Vec<char> = "Привет, мир".chars().collect();
        let ctx_before = extract_context_at_cursor(&line_before, 8);
        assert_eq!(ctx_before.current_prefix, "");
        assert_eq!(ctx_before.word_start, 8);
        assert_eq!(ctx_before.word_end, 8);
        assert_eq!(ctx_before.previous_word, Some("Привет".to_string()));

        // Empty line
        let empty: Vec<char> = Vec::new();
        let ctx_empty = extract_context_at_cursor(&empty, 0);
        assert_eq!(ctx_empty.current_prefix, "");
        assert_eq!(ctx_empty.previous_word, None);
    }
}
