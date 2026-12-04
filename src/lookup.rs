use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

const MAX_LOOKUP_CACHE: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WordSegment {
    pub text: String,
    pub is_yellow: bool,
    pub is_italic: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WordDefinition {
    pub word: String,
    pub lang: Option<String>,
    pub translation: Option<String>,
    pub definition: Option<String>,
    pub text: String,
}

impl WordDefinition {
    pub fn segments(&self) -> Vec<WordSegment> {
        let target_lang = if crate::status::is_russian_locale() {
            "ru"
        } else {
            "en"
        };
        self.segments_for_lang(target_lang)
    }

    pub fn segments_for_lang(&self, target_lang: &str) -> Vec<WordSegment> {
        let mut segs = Vec::new();
        let word_prefix = if let Some(lang) = &self.lang {
            if lang != target_lang {
                format!("{} [{}] — ", self.word, lang)
            } else {
                format!("{} — ", self.word)
            }
        } else {
            format!("{} — ", self.word)
        };
        segs.push(WordSegment {
            text: word_prefix,
            is_yellow: false,
            is_italic: false,
        });

        if let Some(tr) = &self.translation {
            segs.push(WordSegment {
                text: tr.clone(),
                is_yellow: true,
                is_italic: false,
            });
            if self.definition.is_some() {
                segs.push(WordSegment {
                    text: " — ".to_string(),
                    is_yellow: false,
                    is_italic: false,
                });
            }
        }

        if let Some(def) = &self.definition {
            segs.push(WordSegment {
                text: def.clone(),
                is_yellow: false,
                is_italic: true,
            });
        }

        segs
    }

    #[cfg(test)]
    pub fn from_text(s: &str) -> Self {
        let parts: Vec<&str> = s.split(" — ").collect();
        match parts.len() {
            3 => {
                let first = parts[0].trim();
                let (word, lang) = parse_word_and_lang(first);
                Self {
                    word,
                    lang,
                    translation: Some(parts[1].trim().to_string()),
                    definition: Some(parts[2].trim().to_string()),
                    text: s.to_string(),
                }
            }
            2 => {
                let first = parts[0].trim();
                let (word, lang) = parse_word_and_lang(first);
                Self {
                    word,
                    lang,
                    translation: None,
                    definition: Some(parts[1].trim().to_string()),
                    text: s.to_string(),
                }
            }
            _ => Self {
                word: s.to_string(),
                lang: None,
                translation: None,
                definition: None,
                text: s.to_string(),
            },
        }
    }
}

#[cfg(test)]
fn parse_word_and_lang(s: &str) -> (String, Option<String>) {
    if let Some(bracket_start) = s.rfind('[') {
        if let Some(bracket_end) = s.rfind(']') {
            if bracket_end > bracket_start {
                let lang = &s[bracket_start + 1..bracket_end];
                let word = s[..bracket_start].trim();
                return (word.to_string(), Some(lang.to_string()));
            }
        }
    }
    (s.to_string(), None)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SelectionEvent {
    SelectionChanged(Option<String>),
    WordDefinition(WordDefinition),
}

const MAX_SELECTION_BYTES: usize = 65_536;

fn selection_from_raw(raw: &str) -> Option<String> {
    if raw.trim().is_empty() {
        None
    } else {
        Some(raw.to_owned())
    }
}

/// Event-driven primary-selection watcher using `wl-paste --primary --watch` (0% idle CPU).
/// Emits `SelectionEvent::SelectionChanged` immediately for any selected text and, when
/// `word_lookup_enabled` is true, dispatches sanitized single-word queries after `delay_ms`.
pub fn start_selection_watcher(
    word_lookup_enabled: bool,
    delay_ms: u64,
) -> (Receiver<SelectionEvent>, UnixStream) {
    let delay = Duration::from_millis(delay_ms.clamp(200, 15_000));
    let (tx, rx) = mpsc::channel::<SelectionEvent>();
    let (wake_reader, mut wake_writer) = UnixStream::pair().expect("create unix stream pair");
    let _ = wake_reader.set_nonblocking(true);

    let (sel_tx, sel_rx) = word_lookup_enabled
        .then(mpsc::channel::<Option<String>>)
        .map_or((None, None), |(s, r)| (Some(s), Some(r)));
    let (fetch_tx, fetch_rx) = word_lookup_enabled
        .then(mpsc::channel::<String>)
        .map_or((None, None), |(s, r)| (Some(s), Some(r)));

    let tx_watch = tx.clone();
    let mut wake_watch = wake_writer
        .try_clone()
        .expect("clone selection wake writer");

    thread::Builder::new()
        .name("selection-watch".into())
        .spawn(move || {
            let mut is_initial = true;
            let mut last_was_empty = true;
            loop {
                let mut child = match Command::new("wl-paste")
                    .args([
                        "--primary",
                        "--no-newline",
                        "--watch",
                        "sh",
                        "-c",
                        "if [ \"$CLIPBOARD_STATE\" = \"nil\" ] || [ \"$CLIPBOARD_STATE\" = \"clear\" ]; then printf '\\0'; else head -c 65536; printf '\\0'; fi",
                    ])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                {
                    Ok(c) => c,
                    Err(_) => {
                        thread::sleep(Duration::from_secs(2));
                        continue;
                    }
                };

                if let Some(stdout) = child.stdout.take() {
                    let mut reader = BufReader::new(stdout);
                    let mut buf = Vec::with_capacity(256);
                    loop {
                        buf.clear();
                        match reader.read_until(0, &mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                if buf.last() == Some(&0) {
                                    buf.pop();
                                }
                                if buf.len() > MAX_SELECTION_BYTES {
                                    buf.truncate(MAX_SELECTION_BYTES);
                                }
                                // Skip the stale primary selection emitted once at daemon startup
                                if is_initial {
                                    is_initial = false;
                                    continue;
                                }
                                let raw = String::from_utf8_lossy(&buf);
                                let selected = selection_from_raw(&raw);
                                let should_emit = match selected.as_ref() {
                                    Some(_) => {
                                        last_was_empty = false;
                                        true
                                    }
                                    None => {
                                        if last_was_empty {
                                            false
                                        } else {
                                            last_was_empty = true;
                                            true
                                        }
                                    }
                                };
                                if should_emit {
                                    if tx_watch
                                        .send(SelectionEvent::SelectionChanged(selected))
                                        .is_err()
                                    {
                                        let _ = child.kill();
                                        let _ = child.wait();
                                        return;
                                    }
                                    let _ = wake_watch.write_all(&[1]);
                                }
                                if let Some(sel_sender) = sel_tx.as_ref()
                                    && sel_sender.send(sanitize_candidate(&raw)).is_err()
                                {
                                    let _ = child.kill();
                                    let _ = child.wait();
                                    return;
                                }
                            }
                        }
                    }
                }
                let _ = child.kill();
                let _ = child.wait();
                thread::sleep(Duration::from_secs(2));
            }
        })
        .expect("spawn primary selection watcher");

    if let (Some(sel_rx), Some(fetch_tx), Some(fetch_rx)) = (sel_rx, fetch_tx, fetch_rx) {
        // Debounce scheduler: waits `delay` after a selection stabilizes, then forwards to fetch worker.
        thread::Builder::new()
            .name("selection-debounce".into())
            .spawn(move || {
                let mut pending: Option<(String, Instant)> = None;
                let mut last_dispatched = String::new();
                loop {
                    let event = if let Some((_, deadline)) = pending.as_ref() {
                        let now = Instant::now();
                        if *deadline <= now {
                            let (word, _) = pending.take().expect("checked Some");
                            if word != last_dispatched {
                                last_dispatched = word.clone();
                                if fetch_tx.send(word).is_err() {
                                    break;
                                }
                            }
                            continue;
                        }
                        match sel_rx.recv_timeout(*deadline - now) {
                            Ok(ev) => ev,
                            Err(RecvTimeoutError::Timeout) => continue,
                            Err(RecvTimeoutError::Disconnected) => break,
                        }
                    } else {
                        match sel_rx.recv() {
                            Ok(ev) => ev,
                            Err(_) => break,
                        }
                    };

                    match event {
                        Some(word) => {
                            if word == last_dispatched {
                                pending = None;
                            } else if pending.as_ref().map(|(w, _)| w.as_str()) != Some(word.as_str()) {
                                pending = Some((word, Instant::now() + delay));
                            }
                        }
                        None => {
                            pending = None;
                            last_dispatched.clear();
                        }
                    }
                }
            })
            .expect("spawn selection debounce thread");

        // Single online lookup worker with bounded cache and stale-request coalescing.
        thread::Builder::new()
            .name("selection-lookup".into())
            .spawn(move || {
                let mut cache: HashMap<String, WordDefinition> = HashMap::with_capacity(32);
                let mut order: VecDeque<String> = VecDeque::with_capacity(32);

                while let Ok(mut word) = fetch_rx.recv() {
                    while let Ok(newer) = fetch_rx.try_recv() {
                        word = newer;
                    }
                    let def = if let Some(cached) = cache.get(&word) {
                        Some(cached.clone())
                    } else {
                        let fetched = fetch_word_definition(&word);
                        if let Some(ref d) = fetched {
                            if order.len() >= MAX_LOOKUP_CACHE
                                && let Some(oldest) = order.pop_front()
                            {
                                cache.remove(&oldest);
                            }
                            order.push_back(word.clone());
                            cache.insert(word, d.clone());
                        }
                        fetched
                    };
                    if let Some(def) = def {
                        if tx.send(SelectionEvent::WordDefinition(def)).is_err() {
                            break;
                        }
                        let _ = wake_writer.write_all(&[1]);
                    }
                }
            })
            .expect("spawn selection lookup worker");
    }

    (rx, wake_reader)
}

fn is_cjk(c: char) -> bool {
    matches!(c,
        '\u{4E00}'..='\u{9FFF}' |
        '\u{3400}'..='\u{4DBF}' |
        '\u{F900}'..='\u{FAFF}' |
        '\u{3040}'..='\u{309F}' |
        '\u{30A0}'..='\u{30FF}' |
        '\u{AC00}'..='\u{D7AF}'
    )
}

fn sanitize_candidate(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains(char::is_whitespace) {
        return None;
    }
    // Don't treat URLs, file paths, or numbers as dictionary lookup candidates
    if trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with('/')
        || trimmed.starts_with("file://")
    {
        return None;
    }

    // Strip edge punctuation (parentheses, quotes, brackets, comma, dot, colon, etc.)
    let word = trimmed.trim_matches(|c: char| {
        c == '('
            || c == ')'
            || c == '['
            || c == ']'
            || c == '{'
            || c == '}'
            || c == '"'
            || c == '\''
            || c == '`'
            || c == '«'
            || c == '»'
            || c == '“'
            || c == '”'
            || c == '.'
            || c == ','
            || c == ';'
            || c == ':'
            || c == '!'
            || c == '?'
            || c == '<'
            || c == '>'
            || c == '、'
            || c == '。'
            || c == '「'
            || c == '」'
            || c == '『'
            || c == '』'
            || c == '（'
            || c == '）'
    });

    let char_count = word.chars().count();
    let has_cjk = word.chars().any(is_cjk);
    let min_chars = if has_cjk { 1 } else { 2 };
    if char_count < min_chars || char_count > 35 {
        return None;
    }

    // Must contain letters/ideographs and not be purely digits/symbols
    let has_alphabetic = word.chars().any(char::is_alphabetic);
    let valid_chars = word
        .chars()
        .all(|c| c.is_alphabetic() || c == '-' || c == '\'');

    if (has_alphabetic && valid_chars) || has_cjk {
        Some(word.to_string())
    } else {
        None
    }
}

fn translate_text(text: &str, target_lang: &str) -> Option<String> {
    let output = std::process::Command::new("curl")
        .args([
            "-s",
            "-m",
            "4",
            "-G",
            "--data-urlencode",
            &format!("q={text}"),
            &format!("https://translate.googleapis.com/translate_a/single?client=gtx&sl=auto&tl={target_lang}&dt=t"),
        ])
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }

    let json: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    let segments = json.get(0)?.as_array()?;
    let mut parts = Vec::new();
    for seg in segments {
        if let Some(s) = seg.get(0).and_then(|v| v.as_str()) {
            parts.push(s);
        }
    }
    let res = parts.join("").trim().to_string();
    if res.is_empty() { None } else { Some(res) }
}

fn fetch_dictionary_definition(word: &str, lang: &str) -> Vec<String> {
    let url = format!(
        "https://translate.googleapis.com/translate_a/single?client=gtx&sl={lang}&tl={lang}&dt=t&dt=bd&dt=md"
    );
    let output = std::process::Command::new("curl")
        .args([
            "-s",
            "-m",
            "4",
            "-G",
            "--data-urlencode",
            &format!("q={word}"),
            &url,
        ])
        .output()
        .ok();

    let mut defs = Vec::new();
    let Some(output) = output else { return defs; };
    if !output.status.success() { return defs; }

    let Ok(json) = serde_json::from_slice::<serde_json::Value>(&output.stdout) else { return defs; };
    if let Some(def_sections) = json.get(12).and_then(|v| v.as_array()) {
        for sec in def_sections {
            if let Some(def_list) = sec.get(1).and_then(|v| v.as_array()) {
                for d in def_list {
                    if let Some(text) = d.get(0).and_then(|v| v.as_str()) {
                        let text = text.trim();
                        if !text.is_empty() && !defs.iter().any(|d| d == text) {
                            defs.push(text.to_string());
                            if defs.len() >= 2 {
                                return defs;
                            }
                        }
                    }
                }
            }
        }
    }
    defs
}

pub fn fetch_word_definition(word: &str) -> Option<WordDefinition> {
    let target_lang = if crate::status::is_russian_locale() {
        "ru"
    } else {
        "en"
    };
    let url = format!(
        "https://translate.googleapis.com/translate_a/single?client=gtx&sl=auto&tl={target_lang}&dt=t&dt=bd&dt=md"
    );
    let output = std::process::Command::new("curl")
        .args([
            "-s",
            "-m",
            "4",
            "-G",
            "--data-urlencode",
            &format!("q={word}"),
            &url,
        ])
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }

    let json: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    let lang = json
        .get(2)
        .and_then(|v| v.as_str())
        .unwrap_or("auto")
        .to_lowercase();

    // 1. Try to find translation in target UI language
    let mut trans = None;
    if let Some(meanings) = json.get(1).and_then(|v| v.as_array()) {
        for m in meanings {
            if let Some(words) = m.get(1).and_then(|v| v.as_array()) {
                if let Some(first) = words.first().and_then(|v| v.as_str()) {
                    trans = Some(first.trim().to_string());
                    break;
                }
            }
        }
    }
    if trans.is_none() {
        if let Some(t) = json
            .get(0)
            .and_then(|v| v.get(0))
            .and_then(|v| v.get(0))
            .and_then(|v| v.as_str())
        {
            let t = t.trim().to_string();
            if !t.is_empty() && t.to_lowercase() != word.to_lowercase() {
                trans = Some(t);
            }
        }
    }

    // 2. Extract source definitions from data[12]
    let mut source_defs = Vec::new();
    if let Some(def_sections) = json.get(12).and_then(|v| v.as_array()) {
        for sec in def_sections {
            if let Some(def_list) = sec.get(1).and_then(|v| v.as_array()) {
                for d in def_list {
                    if let Some(text) = d.get(0).and_then(|v| v.as_str()) {
                        let text = text.trim();
                        if !text.is_empty() && !source_defs.iter().any(|d| d == text) {
                            source_defs.push(text.to_string());
                            if source_defs.len() >= 2 {
                                break;
                            }
                        }
                    }
                }
            }
            if source_defs.len() >= 2 {
                break;
            }
        }
    }

    // 3. Ensure definitions are in the target UI language
    let mut target_defs = Vec::new();
    if lang == target_lang {
        target_defs = source_defs;
    } else {
        if !source_defs.is_empty() {
            for sd in &source_defs {
                if let Some(tr) = translate_text(sd, target_lang) {
                    if !tr.is_empty() && !target_defs.contains(&tr) {
                        target_defs.push(tr);
                    }
                }
            }
        }
        if target_defs.is_empty() {
            if let Some(t) = &trans {
                let first_word = t.split_whitespace().next().unwrap_or(t).trim_matches(|c: char| !c.is_alphabetic());
                if !first_word.is_empty() {
                    target_defs = fetch_dictionary_definition(first_word, target_lang);
                }
            }
        }
    }

    if lang == target_lang {
        if !target_defs.is_empty() {
            let def_text = target_defs.join(" • ");
            Some(WordDefinition {
                word: word.to_string(),
                lang: Some(target_lang.to_string()),
                translation: None,
                definition: Some(def_text.clone()),
                text: format!("{word} — {def_text}"),
            })
        } else {
            trans.map(|t| WordDefinition {
                word: word.to_string(),
                lang: Some(target_lang.to_string()),
                translation: Some(t.clone()),
                definition: None,
                text: format!("{word} — {t}"),
            })
        }
    } else {
        let tr_str = trans.clone();
        let def_str = if !target_defs.is_empty() {
            Some(target_defs.join(" • "))
        } else {
            None
        };
        let mut parts = Vec::new();
        if let Some(t) = &tr_str {
            parts.push(t.clone());
        }
        if let Some(d) = &def_str {
            parts.push(d.clone());
        }
        if !parts.is_empty() {
            let combined = parts.join(" — ");
            Some(WordDefinition {
                word: word.to_string(),
                lang: Some(lang.clone()),
                translation: tr_str,
                definition: def_str,
                text: format!("{word} [{lang}] — {combined}"),
            })
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sanitize_candidate() {
        assert_eq!(sanitize_candidate("word"), Some("word".to_string()));
        assert_eq!(sanitize_candidate("  word  "), Some("word".to_string()));
        assert_eq!(sanitize_candidate("(word)"), Some("word".to_string()));
        assert_eq!(sanitize_candidate("«практичный»"), Some("практичный".to_string()));
        assert_eq!(sanitize_candidate("two words"), None);
        assert_eq!(sanitize_candidate("https://example.com"), None);
        assert_eq!(sanitize_candidate("/path/to/file"), None);
        assert_eq!(sanitize_candidate("12345"), None);
        assert_eq!(sanitize_candidate("a"), None);
        assert_eq!(sanitize_candidate("猫"), Some("猫".to_string()));
        assert_eq!(sanitize_candidate("「山」"), Some("山".to_string()));
        assert_eq!(sanitize_candidate("爱"), Some("爱".to_string()));
    }

    #[test]
    fn test_word_definition_segments() {
        let def_en = WordDefinition::from_text("serendipity [en] — случайность — интуитивная прозорливость");
        assert_eq!(def_en.word, "serendipity");
        assert_eq!(def_en.lang, Some("en".to_string()));
        assert_eq!(def_en.translation, Some("случайность".to_string()));
        assert_eq!(def_en.definition, Some("интуитивная прозорливость".to_string()));

        let segs = def_en.segments_for_lang("ru");
        assert_eq!(segs.len(), 4);
        assert_eq!(segs[0].text, "serendipity [en] — ");
        assert!(!segs[0].is_yellow && !segs[0].is_italic);
        assert_eq!(segs[1].text, "случайность");
        assert!(segs[1].is_yellow && !segs[1].is_italic);
        assert_eq!(segs[2].text, " — ");
        assert!(!segs[2].is_yellow && !segs[2].is_italic);
        assert_eq!(segs[3].text, "интуитивная прозорливость");
        assert!(!segs[3].is_yellow && segs[3].is_italic);

        let segs_en_ui = def_en.segments_for_lang("en");
        assert_eq!(segs_en_ui[0].text, "serendipity — ");

        let def_ru = WordDefinition::from_text("практичный — Деловитый, экономный");
        assert_eq!(def_ru.word, "практичный");
        assert_eq!(def_ru.lang, None);
        assert_eq!(def_ru.translation, None);
        assert_eq!(def_ru.definition, Some("Деловитый, экономный".to_string()));

        let segs_ru = def_ru.segments_for_lang("ru");
        assert_eq!(segs_ru.len(), 2);
        assert_eq!(segs_ru[0].text, "практичный — ");
        assert!(!segs_ru[0].is_yellow && !segs_ru[0].is_italic);
        assert_eq!(segs_ru[1].text, "Деловитый, экономный");
        assert!(!segs_ru[1].is_yellow && segs_ru[1].is_italic);

        assert_eq!(selection_from_raw(""), None);
        assert_eq!(selection_from_raw("   \n\t "), None);
        assert_eq!(selection_from_raw("a"), Some("a".to_string()));
        assert_eq!(selection_from_raw("hello world"), Some("hello world".to_string()));
    }
}
