// SPDX-License-Identifier: GPL-3.0-or-later

//! Touch Bar SVG Icon Studio core: font outline & raster vectorization, SVG normalization,
//! online icon catalogs (Material Symbols / Lucide / Nerd Fonts), and local icon storage.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    env,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use ab_glyph::{Font, FontVec, OutlineCurve};
use anyhow::{Context, Result, anyhow, bail};
use resvg::tiny_skia::{Color, Pixmap, Transform};
use resvg::usvg;

use crate::keys;

pub const MAX_SVG_BYTES: usize = 256 * 1024;
pub const ICON_SIZES: [u32; 6] = [24, 32, 48, 64, 96, 128];
pub const NERD_FONT_NAME: &str = "JetBrainsMono Nerd Font";

const NERD_ZIP_URL: &str =
    "https://github.com/ryanoasis/nerd-fonts/releases/latest/download/JetBrainsMono.zip";
const GLYPHNAMES_URL: &str =
    "https://raw.githubusercontent.com/ryanoasis/nerd-fonts/master/glyphnames.json";
const JSDELIVR_API: &str = "https://data.jsdelivr.com/v1/packages/npm";
const JSDELIVR_CDN: &str = "https://cdn.jsdelivr.net/npm";

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RasterOptions {
    pub threshold: u8,
    pub invert: bool,
    pub padding: f32,
    pub turdsize: usize,
    pub size: u32,
}

impl Default for RasterOptions {
    fn default() -> Self {
        Self {
            threshold: 128,
            invert: false,
            padding: 2.0,
            turdsize: 2,
            size: 24,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OnlineIconHit {
    pub source: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredIcon {
    pub name: String,
    pub file_name: String,
    pub path: PathBuf,
    pub is_user: bool,
}

fn cache_dir() -> PathBuf {
    env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."))
                .join(".cache")
        })
        .join("t2-touchbar-ultra/icon-studio")
}

fn fonts_config_path() -> PathBuf {
    keys::path()
        .parent()
        .map(|p| p.join("icon-studio-fonts.json"))
        .unwrap_or_else(|| PathBuf::from("icon-studio-fonts.json"))
}

fn fmt_f(v: f32) -> String {
    let s = format!("{v:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" || s.is_empty() {
        "0".to_string()
    } else {
        s.to_string()
    }
}

pub fn sanitize_icon_name(raw: &str) -> String {
    let trimmed = raw.trim();
    let stem = trimmed
        .strip_suffix(".svg")
        .or_else(|| trimmed.strip_suffix(".SVG"))
        .unwrap_or(trimmed);
    let clean: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let clean = clean.trim_matches('_');
    if clean.is_empty() {
        "icon".to_string()
    } else {
        clean.to_string()
    }
}

fn is_pua_code(code: u32) -> bool {
    (0xE000..=0xF8FF).contains(&code) || (0xF0000..=0x10FFFD).contains(&code)
}

pub fn parse_glyph_input(raw: &str) -> String {
    let s = raw.trim().trim_matches(|c| matches!(c, '"' | '\'' | '„' | '“' | '”'));
    if s.is_empty() {
        return String::new();
    }

    // First replace explicit codepoint prefixes (U+, u+, 0x, \u, \U)
    let mut pass1 = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &s[i..];
        let prefix_len = if rest.starts_with("U+")
            || rest.starts_with("u+")
            || rest.starts_with("0x")
            || rest.starts_with("0X")
            || rest.starts_with("\\u")
            || rest.starts_with("\\U")
        {
            Some(2)
        } else {
            None
        };
        if let Some(plen) = prefix_len {
            let hex_part: String = rest[plen..]
                .chars()
                .take(6)
                .take_while(|c| c.is_ascii_hexdigit())
                .collect();
            if hex_part.len() >= 4
                && let Ok(code) = u32::from_str_radix(&hex_part, 16)
                && let Some(ch) = char::from_u32(code)
            {
                pass1.push(ch);
                i += plen + hex_part.len();
                continue;
            }
        }
        let ch = rest.chars().next().unwrap();
        pass1.push(ch);
        i += ch.len_utf8();
    }

    // Second pass: convert standalone 4..6 hex digit PUA tokens (e.g. f4bc, f0edf)
    let mut out = String::with_capacity(pass1.len());
    let chars: Vec<char> = pass1.chars().collect();
    let mut k = 0;
    while k < chars.len() {
        if chars[k].is_ascii_hexdigit() {
            let prev_word = k > 0 && (chars[k - 1].is_alphanumeric() || chars[k - 1] == '_');
            let mut end = k;
            while end < chars.len() && chars[end].is_ascii_hexdigit() {
                end += 1;
            }
            let next_word =
                end < chars.len() && (chars[end].is_alphanumeric() || chars[end] == '_');
            let len = end - k;
            if !prev_word && !next_word && (4..=6).contains(&len) {
                let tok: String = chars[k..end].iter().collect();
                if let Ok(code) = u32::from_str_radix(&tok, 16)
                    && is_pua_code(code)
                    && let Some(ch) = char::from_u32(code)
                {
                    out.push(ch);
                    k = end;
                    continue;
                }
            }
            for &c in &chars[k..end] {
                out.push(c);
            }
            k = end;
        } else {
            out.push(chars[k]);
            k += 1;
        }
    }
    out
}

fn resolve_font_file(pattern: &str) -> Result<(PathBuf, u32)> {
    let out = Command::new("fc-match")
        .args(["-f", "%{file}\t%{index}", pattern])
        .output()
        .context("failed to run fc-match")?;
    if !out.status.success() {
        bail!("fc-match exited with {}", out.status);
    }
    let line = String::from_utf8_lossy(&out.stdout);
    let mut parts = line.trim().split('\t');
    let file = parts
        .next()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("fc-match returned empty font path"))?;
    let index = parts
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    Ok((PathBuf::from(file), index))
}

fn load_ab_font(path: &Path, index: u32) -> Result<FontVec> {
    let bytes = fs::read(path).with_context(|| format!("read font {}", path.display()))?;
    FontVec::try_from_vec_and_index(bytes, index)
        .map_err(|_| anyhow!("failed to parse font {} (index {index})", path.display()))
}

fn format_path_data(curves: &[(f32, f32, OutlineCurve)]) -> (String, f32, f32, f32, f32) {
    use std::fmt::Write as _;
    let mut d = String::with_capacity(curves.len() * 24);
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut track = |x: f32, y: f32| {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    };
    let mut cur: Option<(f32, f32)> = None;

    for &(ox, _oy, ref curve) in curves {
        let (sx, sy) = match curve {
            OutlineCurve::Line(p0, _)
            | OutlineCurve::Quad(p0, _, _)
            | OutlineCurve::Cubic(p0, _, _, _) => (ox + p0.x, -p0.y),
        };
        if cur.is_none_or(|(cx, cy)| (cx - sx).abs() > 1e-2 || (cy - sy).abs() > 1e-2) {
            if !d.is_empty() {
                d.push(' ');
            }
            let _ = write!(d, "M{} {}", fmt_f(sx), fmt_f(sy));
            track(sx, sy);
        }
        match curve {
            OutlineCurve::Line(_, p1) => {
                let (x1, y1) = (ox + p1.x, -p1.y);
                let _ = write!(d, " L{} {}", fmt_f(x1), fmt_f(y1));
                track(x1, y1);
                cur = Some((x1, y1));
            }
            OutlineCurve::Quad(_, p1, p2) => {
                let (x1, y1) = (ox + p1.x, -p1.y);
                let (x2, y2) = (ox + p2.x, -p2.y);
                let _ = write!(
                    d,
                    " Q{} {} {} {}",
                    fmt_f(x1),
                    fmt_f(y1),
                    fmt_f(x2),
                    fmt_f(y2)
                );
                track(x1, y1);
                track(x2, y2);
                cur = Some((x2, y2));
            }
            OutlineCurve::Cubic(_, p1, p2, p3) => {
                let (x1, y1) = (ox + p1.x, -p1.y);
                let (x2, y2) = (ox + p2.x, -p2.y);
                let (x3, y3) = (ox + p3.x, -p3.y);
                let _ = write!(
                    d,
                    " C{} {} {} {} {} {}",
                    fmt_f(x1),
                    fmt_f(y1),
                    fmt_f(x2),
                    fmt_f(y2),
                    fmt_f(x3),
                    fmt_f(y3)
                );
                track(x1, y1);
                track(x2, y2);
                track(x3, y3);
                cur = Some((x3, y3));
            }
        }
    }
    (d, min_x, min_y, max_x, max_y)
}

pub fn text_to_svg(
    raw_text: &str,
    font_family: &str,
    bold: bool,
    padding: f32,
    size: u32,
) -> Result<String> {
    let text = parse_glyph_input(raw_text);
    if text.is_empty() {
        bail!("text input is empty");
    }
    let pattern = if bold {
        format!("{font_family}:bold")
    } else {
        font_family.to_string()
    };
    let (primary_path, primary_idx) = resolve_font_file(&pattern)?;
    let primary_font = load_ab_font(&primary_path, primary_idx)?;

    let primary_upem = primary_font.units_per_em().unwrap_or(1000.0).max(1.0);
    let mut curves: Vec<(f32, f32, OutlineCurve)> = Vec::new();
    let mut pen_x = 0.0f32;

    for ch in text.chars() {
        let fallback_font: Option<FontVec> = if primary_font.glyph_id(ch).0 == 0
            && !ch.is_whitespace()
            && let Ok((fb_path, fb_idx)) =
                resolve_font_file(&format!(":charset={:x}", ch as u32))
            && let Ok(fb_font) = load_ab_font(&fb_path, fb_idx)
            && fb_font.glyph_id(ch).0 != 0
        {
            Some(fb_font)
        } else {
            None
        };
        let chosen = fallback_font.as_ref().unwrap_or(&primary_font);
        let gid = chosen.glyph_id(ch);

        let scale_ratio = primary_upem / chosen.units_per_em().unwrap_or(primary_upem).max(1.0);
        if let Some(outline) = chosen.outline(gid) {
            for curve in outline.curves {
                let scaled = match curve {
                    OutlineCurve::Line(a, b) => OutlineCurve::Line(
                        ab_glyph::point(a.x * scale_ratio, a.y * scale_ratio),
                        ab_glyph::point(b.x * scale_ratio, b.y * scale_ratio),
                    ),
                    OutlineCurve::Quad(a, b, c) => OutlineCurve::Quad(
                        ab_glyph::point(a.x * scale_ratio, a.y * scale_ratio),
                        ab_glyph::point(b.x * scale_ratio, b.y * scale_ratio),
                        ab_glyph::point(c.x * scale_ratio, c.y * scale_ratio),
                    ),
                    OutlineCurve::Cubic(a, b, c, d) => OutlineCurve::Cubic(
                        ab_glyph::point(a.x * scale_ratio, a.y * scale_ratio),
                        ab_glyph::point(b.x * scale_ratio, b.y * scale_ratio),
                        ab_glyph::point(c.x * scale_ratio, c.y * scale_ratio),
                        ab_glyph::point(d.x * scale_ratio, d.y * scale_ratio),
                    ),
                };
                curves.push((pen_x, 0.0, scaled));
            }
        }
        pen_x += chosen.h_advance_unscaled(gid) * scale_ratio;
    }

    if curves.is_empty() {
        bail!("font has no vector outlines for this text (check Nerd Font / glyphs)");
    }

    let (d, min_x, min_y, max_x, max_y) = format_path_data(&curves);
    let w = (max_x - min_x).max(1e-3);
    let h = (max_y - min_y).max(1e-3);
    let size = size.clamp(16, 256);
    let pad = padding.max(0.0) * (size as f32) / 24.0;
    let avail = ((size as f32) - 2.0 * pad).max(1.0);
    let s = avail / w.max(h);
    let ox = (size as f32 - w * s) / 2.0 - min_x * s;
    let oy = (size as f32 - h * s) / 2.0 - min_y * s;

    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {size} {size}\" width=\"{size}\" height=\"{size}\" fill=\"#ffffff\">\n  <g transform=\"translate({ox} {oy}) scale({s})\">\n    <path d=\"{d}\"/>\n  </g>\n</svg>\n",
        ox = fmt_f(ox),
        oy = fmt_f(oy),
        s = fmt_f(s),
    );
    usvg::Tree::from_str(&svg, &usvg::Options::default())
        .map_err(|e| anyhow!("invalid generated text SVG: {e}"))?;
    Ok(svg)
}

pub fn system_fonts() -> Vec<String> {
    let Ok(out) = Command::new("fc-list").args([":", "family"]).output() else {
        return Vec::new();
    };
    let mut set = HashSet::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if let Some(first) = line.split(',').next().map(str::trim).filter(|s| !s.is_empty()) {
            set.insert(first.to_string());
        }
    }
    let mut list: Vec<String> = set.into_iter().collect();
    list.sort_by_key(|a| a.to_ascii_lowercase());
    list
}

pub fn is_nerd_font_installed() -> bool {
    system_fonts().iter().any(|f| f == NERD_FONT_NAME)
}

pub fn load_font_favorites() -> Vec<String> {
    if let Ok(text) = fs::read_to_string(fonts_config_path())
        && let Ok(list) = serde_json::from_str::<Vec<String>>(&text)
        && !list.is_empty()
    {
        return list;
    }
    let mut favs = vec![
        "Sans".to_string(),
        "Serif".to_string(),
        "Monospace".to_string(),
    ];
    if is_nerd_font_installed() {
        favs.push(NERD_FONT_NAME.to_string());
    }
    favs
}

pub fn save_font_favorites(favs: &[String]) -> Result<()> {
    let path = fonts_config_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(favs)?;
    fs::write(path, json)?;
    Ok(())
}

pub fn install_jetbrains_nerd_font() -> Result<()> {
    let dest = env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".local/share/fonts/JetBrainsMonoNF");
    fs::create_dir_all(&dest)?;
    let tmp_zip = cache_dir().join("JetBrainsMono.zip");
    if let Some(parent) = tmp_zip.parent() {
        fs::create_dir_all(parent)?;
    }
    let status = Command::new("curl")
        .args(["-fsSL", "--max-time", "120", "-o"])
        .arg(&tmp_zip)
        .arg(NERD_ZIP_URL)
        .status()
        .context("failed to run curl")?;
    if !status.success() {
        let _ = fs::remove_file(&tmp_zip);
        bail!("failed to download JetBrainsMono Nerd Font");
    }
    let extracted = Command::new("unzip")
        .args(["-o", "-q"])
        .arg(&tmp_zip)
        .arg("-d")
        .arg(&dest)
        .status()
        .is_ok_and(|s| s.success())
        || Command::new("bsdtar")
            .arg("-xf")
            .arg(&tmp_zip)
            .arg("-C")
            .arg(&dest)
            .status()
            .is_ok_and(|s| s.success());
    let _ = fs::remove_file(&tmp_zip);
    if !extracted {
        bail!("failed to extract JetBrainsMono.zip (install unzip or libarchive/bsdtar)");
    }
    let _ = Command::new("fc-cache").args(["-f"]).status();
    Ok(())
}

pub fn rgba_to_svg(width: u32, height: u32, rgba: &[u8], opts: RasterOptions) -> Result<String> {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 || rgba.len() < w * h * 4 {
        bail!("invalid RGBA image buffer");
    }

    // 1. Alpha composite over white, compute grayscale luminance, threshold to binary mask
    let mut fg = vec![0u8; w * h];
    let thr = i32::from(opts.threshold);
    for idx in 0..(w * h) {
        let p = &rgba[idx * 4..idx * 4 + 4];
        let a = i32::from(p[3]);
        let r = (i32::from(p[0]) * a + 255 * (255 - a)) / 255;
        let g = (i32::from(p[1]) * a + 255 * (255 - a)) / 255;
        let b = (i32::from(p[2]) * a + 255 * (255 - a)) / 255;
        let lum = (r * 299 + g * 587 + b * 114) / 1000;
        let lum = if opts.invert { 255 - lum } else { lum };
        if lum < thr {
            fg[idx] = 1;
        }
    }

    // 2. Despeckle small 4-connected foreground islands (matching potrace -t turdsize)
    if opts.turdsize > 0 {
        let mut seen = vec![0u8; w * h];
        let mut queue = VecDeque::new();
        let mut comp = Vec::new();
        for start in 0..(w * h) {
            if fg[start] == 0 || seen[start] != 0 {
                continue;
            }
            seen[start] = 1;
            queue.clear();
            comp.clear();
            queue.push_back(start);
            while let Some(pos) = queue.pop_front() {
                comp.push(pos);
                let x = pos % w;
                let y = pos / w;
                let neighbors = [
                    (x > 0).then(|| pos - 1),
                    (x + 1 < w).then(|| pos + 1),
                    (y > 0).then(|| pos - w),
                    (y + 1 < h).then(|| pos + w),
                ];
                for nb in neighbors.into_iter().flatten() {
                    if fg[nb] != 0 && seen[nb] == 0 {
                        seen[nb] = 1;
                        queue.push_back(nb);
                    }
                }
            }
            if comp.len() <= opts.turdsize {
                for pos in &comp {
                    fg[*pos] = 0;
                }
            }
        }
    }

    // 3. Crop to tight motif bounding box
    let mut min_x = w;
    let mut min_y = h;
    let mut max_x = 0usize;
    let mut max_y = 0usize;
    let mut any = false;
    for y in 0..h {
        let row = &fg[y * w..(y + 1) * w];
        for (x, &v) in row.iter().enumerate() {
            if v != 0 {
                any = true;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    if !any {
        bail!("no foreground motif found (try adjusting threshold or Invert)");
    }

    let cw = max_x - min_x + 1;
    let ch = max_y - min_y + 1;
    let mut cropped = vec![0u8; cw * ch];
    for y in 0..ch {
        let src_start = (min_y + y) * w + min_x;
        cropped[y * cw..(y + 1) * cw].copy_from_slice(&fg[src_start..src_start + cw]);
    }

    if let Ok(svg) = vectorize_with_potrace(cw, ch, &cropped, opts) {
        return Ok(svg);
    }
    vectorize_pure_rust(cw, ch, &cropped, opts)
}

fn vectorize_with_potrace(
    cw: usize,
    ch: usize,
    bits: &[u8],
    opts: RasterOptions,
) -> Result<String> {
    let dir = env::temp_dir().join(format!(
        "t2-icon-potrace-{}-{}",
        std::process::id(),
        cw.saturating_mul(100_003) ^ ch
    ));
    fs::create_dir_all(&dir)?;
    let pbm_path = dir.join("in.pbm");
    let svg_path = dir.join("out.svg");

    let write_res = (|| -> Result<String> {
        let mut pbm = Vec::with_capacity(32 + ((cw + 7) / 8) * ch);
        let _ = writeln!(pbm, "P4\n{cw} {ch}");
        for y in 0..ch {
            let mut byte = 0u8;
            let mut bit_idx = 0u8;
            for x in 0..cw {
                if bits[y * cw + x] != 0 {
                    byte |= 1 << (7 - bit_idx);
                }
                bit_idx += 1;
                if bit_idx == 8 {
                    pbm.push(byte);
                    byte = 0;
                    bit_idx = 0;
                }
            }
            if bit_idx > 0 {
                pbm.push(byte);
            }
        }
        fs::write(&pbm_path, pbm)?;

        let status = Command::new("potrace")
            .args([
                "-b",
                "svg",
                "--flat",
                "-r",
                "72",
                "-u",
                "1",
                "-t",
                &opts.turdsize.to_string(),
                "-o",
            ])
            .arg(&svg_path)
            .arg(&pbm_path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        if !status.success() {
            bail!("potrace failed");
        }
        let raw = fs::read_to_string(&svg_path)?;
        let doc = usvg::roxmltree::Document::parse(&raw)?;
        let mut g_transform: Option<String> = None;
        let mut path_data = Vec::new();
        for node in doc.descendants() {
            if node.has_tag_name("g")
                && let Some(tr) = node.attribute("transform")
            {
                g_transform = Some(tr.to_string());
            } else if node.has_tag_name("path")
                && let Some(d) = node.attribute("d")
            {
                let normalized: String = d.split_whitespace().collect::<Vec<_>>().join(" ");
                if !normalized.is_empty() {
                    path_data.push(normalized);
                }
            }
        }
        let g_tr = g_transform.ok_or_else(|| anyhow!("missing potrace transform"))?;
        if path_data.is_empty() {
            bail!("potrace emitted empty path");
        }
        let size = opts.size.clamp(16, 256);
        let pad = opts.padding.max(0.0) * (size as f32) / 24.0;
        let avail = ((size as f32) - 2.0 * pad).max(1.0);
        let s = avail / (cw.max(ch) as f32);
        let ox = ((size as f32) - (cw as f32) * s) / 2.0;
        let oy = ((size as f32) - (ch as f32) * s) / 2.0;
        let svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {size} {size}\" width=\"{size}\" height=\"{size}\" fill=\"#ffffff\">\n  <g transform=\"translate({ox} {oy}) scale({s})\">\n    <g transform=\"{g_tr}\">\n      <path d=\"{d}\"/>\n    </g>\n  </g>\n</svg>\n",
            ox = fmt_f(ox),
            oy = fmt_f(oy),
            s = fmt_f(s),
            d = path_data.join(" "),
        );
        usvg::Tree::from_str(&svg, &usvg::Options::default())?;
        Ok(svg)
    })();
    let _ = fs::remove_dir_all(&dir);
    write_res
}

fn rdp_simplify(pts: &[(f32, f32)], eps: f32) -> Vec<(f32, f32)> {
    if pts.len() <= 2 {
        return pts.to_vec();
    }
    let (ax, ay) = pts[0];
    let (bx, by) = pts[pts.len() - 1];
    let dx = bx - ax;
    let dy = by - ay;
    let len2 = dx * dx + dy * dy;

    let mut max_d = 0.0f32;
    let mut split = 0usize;
    for (i, &(px, py)) in pts.iter().enumerate().take(pts.len() - 1).skip(1) {
        let d = if len2 < 1e-6 {
            ((px - ax).powi(2) + (py - ay).powi(2)).sqrt()
        } else {
            ((px - ax) * dy - (py - ay) * dx).abs() / len2.sqrt()
        };
        if d > max_d {
            max_d = d;
            split = i;
        }
    }
    if max_d > eps && split > 0 {
        let mut left = rdp_simplify(&pts[..=split], eps);
        let right = rdp_simplify(&pts[split..], eps);
        left.pop();
        left.extend_from_slice(&right);
        left
    } else {
        vec![pts[0], pts[pts.len() - 1]]
    }
}

fn rdp_closed(loop_pts: &[(f32, f32)], eps: f32) -> Vec<(f32, f32)> {
    let n = loop_pts.len();
    if n <= 3 {
        return loop_pts.to_vec();
    }
    let (ax, ay) = loop_pts[0];
    let mut far_idx = 0usize;
    let mut far_d2 = -1.0f32;
    for (i, &(bx, by)) in loop_pts.iter().enumerate().skip(1) {
        let d2 = (bx - ax).powi(2) + (by - ay).powi(2);
        if d2 > far_d2 {
            far_d2 = d2;
            far_idx = i;
        }
    }
    if far_idx == 0 {
        return loop_pts.to_vec();
    }
    let half1 = rdp_simplify(&loop_pts[..=far_idx], eps);
    let mut seq2 = Vec::with_capacity(n - far_idx + 1);
    seq2.extend_from_slice(&loop_pts[far_idx..]);
    seq2.push(loop_pts[0]);
    let half2 = rdp_simplify(&seq2, eps);
    let mut out = half1;
    out.pop();
    out.extend_from_slice(&half2);
    out.pop();
    out
}

fn vectorize_pure_rust(
    cw: usize,
    ch: usize,
    bits: &[u8],
    opts: RasterOptions,
) -> Result<String> {
    // Downsample very large bitmaps so vector paths remain compact & well below 256 KiB
    let (w, h, mask): (usize, usize, Vec<u8>) = if cw.max(ch) > 192 {
        let scale = 192.0 / (cw.max(ch) as f32);
        let nw = ((cw as f32 * scale).round() as usize).max(8);
        let nh = ((ch as f32 * scale).round() as usize).max(8);
        let mut ds = vec![0u8; nw * nh];
        for ny in 0..nh {
            let y0 = (ny * ch) / nh;
            let y1 = (((ny + 1) * ch) / nh).max(y0 + 1).min(ch);
            for nx in 0..nw {
                let x0 = (nx * cw) / nw;
                let x1 = (((nx + 1) * cw) / nw).max(x0 + 1).min(cw);
                let mut sum = 0usize;
                let mut total = 0usize;
                for sy in y0..y1 {
                    for sx in x0..x1 {
                        sum += usize::from(bits[sy * cw + sx]);
                        total += 1;
                    }
                }
                if sum * 2 >= total {
                    ds[ny * nw + nx] = 1;
                }
            }
        }
        (nw, nh, ds)
    } else {
        (cw, ch, bits.to_vec())
    };

    let mut adj: HashMap<(isize, isize), Vec<(isize, isize)>> = HashMap::new();
    let get = |x: isize, y: isize| -> bool {
        if x < 0 || y < 0 || x >= w as isize || y >= h as isize {
            false
        } else {
            mask[(y as usize) * w + (x as usize)] != 0
        }
    };
    for y in 0..(h as isize) {
        for x in 0..(w as isize) {
            if !get(x, y) {
                continue;
            }
            if !get(x, y - 1) {
                adj.entry((x, y)).or_default().push((x + 1, y));
            }
            if !get(x + 1, y) {
                adj.entry((x + 1, y)).or_default().push((x + 1, y + 1));
            }
            if !get(x, y + 1) {
                adj.entry((x + 1, y + 1)).or_default().push((x, y + 1));
            }
            if !get(x - 1, y) {
                adj.entry((x, y + 1)).or_default().push((x, y));
            }
        }
    }

    let mut keys: Vec<(isize, isize)> = adj.keys().copied().collect();
    keys.sort_unstable();

    let mut loops: Vec<Vec<(f32, f32)>> = Vec::new();
    for start in keys {
        loop {
            let Some(first_next) = adj.get_mut(&start).and_then(|v| (!v.is_empty()).then(|| v.remove(0))) else {
                break;
            };
            let mut raw = vec![start, first_next];
            let mut prev = start;
            let mut cur = first_next;
            while cur != start {
                let dx = (cur.0 - prev.0).signum();
                let dy = (cur.1 - prev.1).signum();
                // Right turn -> straight -> left turn keeps foreground separated cleanly
                let prefs = [(-dy, dx), (dx, dy), (dy, -dx)];
                let Some(next) = adj.get_mut(&cur).and_then(|edges| {
                    if edges.is_empty() {
                        return None;
                    }
                    let pos = prefs
                        .iter()
                        .find_map(|&(px, py)| {
                            edges
                                .iter()
                                .position(|&(nx, ny)| (nx - cur.0).signum() == px && (ny - cur.1).signum() == py)
                        })
                        .unwrap_or(0);
                    Some(edges.remove(pos))
                }) else {
                    break;
                };
                prev = cur;
                cur = next;
                if cur != start {
                    raw.push(cur);
                }
            }
            if raw.len() >= 3 {
                // Remove collinear intermediate vertices
                let n = raw.len();
                let mut corners = Vec::with_capacity(n);
                for i in 0..n {
                    let a = raw[(i + n - 1) % n];
                    let b = raw[i];
                    let c = raw[(i + 1) % n];
                    let cross = (b.0 - a.0) * (c.1 - b.1) - (b.1 - a.1) * (c.0 - b.0);
                    if cross != 0 {
                        corners.push((b.0 as f32, b.1 as f32));
                    }
                }
                let simplified = rdp_closed(&corners, 0.65);
                if simplified.len() >= 3 {
                    loops.push(simplified);
                }
            }
        }
    }

    if loops.is_empty() {
        bail!("failed to trace vector outline");
    }

    use std::fmt::Write as _;
    let mut d = String::new();
    for pts in &loops {
        if !d.is_empty() {
            d.push(' ');
        }
        let m = pts.len();
        if m <= 3 {
            let _ = write!(d, "M{} {}", fmt_f(pts[0].0), fmt_f(pts[0].1));
            for &(px, py) in &pts[1..] {
                let _ = write!(d, " L{} {}", fmt_f(px), fmt_f(py));
            }
            d.push_str(" Z");
        } else {
            let m0x = (pts[m - 1].0 + pts[0].0) * 0.5;
            let m0y = (pts[m - 1].1 + pts[0].1) * 0.5;
            let _ = write!(d, "M{} {}", fmt_f(m0x), fmt_f(m0y));
            for i in 0..m {
                let (cx, cy) = pts[i];
                let (nx, ny) = pts[(i + 1) % m];
                let mx = (cx + nx) * 0.5;
                let my = (cy + ny) * 0.5;
                let _ = write!(
                    d,
                    " Q{} {} {} {}",
                    fmt_f(cx),
                    fmt_f(cy),
                    fmt_f(mx),
                    fmt_f(my)
                );
            }
            d.push_str(" Z");
        }
    }

    let size = opts.size.clamp(16, 256);
    let pad = opts.padding.max(0.0) * (size as f32) / 24.0;
    let avail = ((size as f32) - 2.0 * pad).max(1.0);
    let s = avail / (w.max(h) as f32);
    let ox = ((size as f32) - (w as f32) * s) / 2.0;
    let oy = ((size as f32) - (h as f32) * s) / 2.0;
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {size} {size}\" width=\"{size}\" height=\"{size}\" fill=\"#ffffff\">\n  <g transform=\"translate({ox} {oy}) scale({s})\">\n    <path fill-rule=\"evenodd\" d=\"{d}\"/>\n  </g>\n</svg>\n",
        ox = fmt_f(ox),
        oy = fmt_f(oy),
        s = fmt_f(s),
    );
    usvg::Tree::from_str(&svg, &usvg::Options::default())?;
    Ok(svg)
}
fn xml_escape_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

fn xml_escape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

fn recolor_paint_val(val: &str) -> Option<&'static str> {
    let low = val.trim().to_ascii_lowercase();
    if low.is_empty() || low == "none" || low == "transparent" || low.starts_with("url(") {
        None
    } else {
        Some("#ffffff")
    }
}

fn recolor_style_attr(style: &str) -> String {
    let mut parts = Vec::new();
    for decl in style.split(';') {
        let trimmed = decl.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((prop, val)) = trimmed.split_once(':') {
            let p_low = prop.trim().to_ascii_lowercase();
            if (p_low == "fill" || p_low == "stroke")
                && let Some(rep) = recolor_paint_val(val)
            {
                parts.push(format!("{}:{rep}", prop.trim()));
                continue;
            }
        }
        parts.push(trimmed.to_string());
    }
    parts.join(";")
}

fn serialize_svg_node(node: usvg::roxmltree::Node<'_, '_>, monochrome: bool, out: &mut String) {
    match node.node_type() {
        usvg::roxmltree::NodeType::Element => {
            let tag = node.tag_name().name();
            if matches!(tag, "title" | "desc" | "metadata") {
                return;
            }
            if let Some(ns) = node.tag_name().namespace()
                && ns != "http://www.w3.org/2000/svg"
            {
                return;
            }
            out.push('<');
            out.push_str(tag);
            for attr in node.attributes() {
                if let Some(ns) = attr.namespace()
                    && ns != "http://www.w3.org/2000/svg"
                    && attr.name() != "href"
                {
                    continue;
                }
                let name = attr.name();
                let val_owned;
                let val = if monochrome && (name == "fill" || name == "stroke") {
                    recolor_paint_val(attr.value()).unwrap_or(attr.value())
                } else if monochrome && name == "style" {
                    val_owned = recolor_style_attr(attr.value());
                    &val_owned
                } else {
                    attr.value()
                };
                out.push(' ');
                out.push_str(name);
                out.push_str("=\"");
                out.push_str(&xml_escape_attr(val));
                out.push('"');
            }
            if !node.has_children() {
                out.push_str("/>");
                return;
            }
            out.push('>');
            for child in node.children() {
                serialize_svg_node(child, monochrome, out);
            }
            out.push_str("</");
            out.push_str(tag);
            out.push('>');
        }
        usvg::roxmltree::NodeType::Text => {
            if let Some(txt) = node.text() {
                out.push_str(&xml_escape_text(txt));
            }
        }
        _ => {}
    }
}

fn parse_viewbox(raw: Option<&str>, fallback_w: f32, fallback_h: f32) -> (f32, f32, f32, f32) {
    if let Some(vb) = raw {
        let nums: Vec<f32> = vb
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse::<f32>().ok())
            .collect();
        if nums.len() == 4 && nums[2] > 0.0 && nums[3] > 0.0 {
            return (nums[0], nums[1], nums[2], nums[3]);
        }
    }
    (0.0, 0.0, fallback_w.max(1.0), fallback_h.max(1.0))
}

pub fn normalize_svg(
    svg_text: &str,
    size: u32,
    padding: f32,
    monochrome_white: bool,
) -> Result<String> {
    let tree = usvg::Tree::from_str(svg_text, &usvg::Options::default())
        .map_err(|e| anyhow!("invalid SVG input: {e}"))?;
    let doc = usvg::roxmltree::Document::parse(svg_text).map_err(|e| anyhow!("XML parse: {e}"))?;
    let root = doc.root_element();
    if root.tag_name().name() != "svg" {
        bail!("root XML element is not <svg>");
    }

    let tsize = tree.size();
    let (vx, vy, vw, vh) = parse_viewbox(root.attribute("viewBox"), tsize.width(), tsize.height());
    let size = size.clamp(16, 256);
    let pad = padding.max(0.0) * (size as f32) / 24.0;
    let avail = ((size as f32) - 2.0 * pad).max(1.0);
    let s = avail / vw.max(vh).max(1e-3);
    let dx = (size as f32 - vw * s) / 2.0;
    let dy = (size as f32 - vh * s) / 2.0;

    let mut out = String::with_capacity(svg_text.len() + 256);
    out.push_str("<svg xmlns=\"http://www.w3.org/2000/svg\"");
    let has_xlink = svg_text.contains("xlink:");
    if has_xlink {
        out.push_str(" xmlns:xlink=\"http://www.w3.org/1999/xlink\"");
    }
    out.push_str(&format!(
        " viewBox=\"0 0 {size} {size}\" width=\"{size}\" height=\"{size}\""
    ));

    let mut saw_fill = false;
    for attr_name in ["fill", "stroke", "stroke-width", "stroke-linecap", "stroke-linejoin"] {
        if let Some(val) = root.attribute(attr_name) {
            if attr_name == "fill" {
                saw_fill = true;
            }
            let out_val = if monochrome_white && (attr_name == "fill" || attr_name == "stroke") {
                recolor_paint_val(val).unwrap_or(val)
            } else {
                val
            };
            out.push_str(&format!(" {attr_name}=\"{}\"", xml_escape_attr(out_val)));
        }
    }
    if monochrome_white && !saw_fill {
        out.push_str(" fill=\"#ffffff\"");
    }
    out.push_str(">\n  <g transform=\"translate(");
    out.push_str(&fmt_f(dx));
    out.push(' ');
    out.push_str(&fmt_f(dy));
    out.push_str(") scale(");
    out.push_str(&fmt_f(s));
    out.push_str(") translate(");
    out.push_str(&fmt_f(-vx));
    out.push(' ');
    out.push_str(&fmt_f(-vy));
    out.push_str(")\">\n");

    for child in root.children() {
        serialize_svg_node(child, monochrome_white, &mut out);
    }
    out.push_str("\n  </g>\n</svg>\n");

    if out.len() > MAX_SVG_BYTES {
        bail!("normalized SVG exceeds 256 KiB limit ({} bytes)", out.len());
    }
    usvg::Tree::from_str(&out, &usvg::Options::default())
        .map_err(|e| anyhow!("invalid normalized SVG: {e}"))?;
    Ok(out)
}

pub fn render_svg_rgba(svg_bytes: &[u8], width: u32, height: u32, dark_bg: bool) -> Option<Vec<u8>> {
    if width == 0 || height == 0 {
        return None;
    }
    let tree = usvg::Tree::from_data(svg_bytes, &usvg::Options::default()).ok()?;
    let size = tree.size();
    let (sw, sh) = (size.width(), size.height());
    if sw <= 0.0 || sh <= 0.0 {
        return None;
    }
    let scale = (width as f32 / sw).min(height as f32 / sh);
    let dx = (width as f32 - sw * scale) * 0.5;
    let dy = (height as f32 - sh * scale) * 0.5;
    let mut pixmap = Pixmap::new(width, height)?;
    if dark_bg {
        pixmap.fill(Color::BLACK);
    }
    let transform = Transform::from_row(scale, 0.0, 0.0, scale, dx, dy);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    Some(pixmap.take())
}

fn curl_get(url: &str) -> Result<Vec<u8>> {
    let out = Command::new("curl")
        .args(["-fsSL", "--max-time", "20", "-A", "t2-touchbar-ultra", url])
        .output()
        .context("failed to run curl")?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr);
        bail!("HTTP download failed: {}", msg.trim());
    }
    Ok(out.stdout)
}

#[derive(serde::Deserialize, serde::Serialize)]
struct CatalogIndex {
    version: String,
    names: Vec<String>,
}

fn online_source_meta(source: &str) -> Result<(&'static str, &'static str)> {
    match source {
        "material" => Ok(("@material-symbols/svg-400", "/outlined/")),
        "lucide" => Ok(("lucide-static", "/icons/")),
        _ => bail!("unknown icon catalog source: {source}"),
    }
}

fn load_catalog_index(source: &str) -> Result<CatalogIndex> {
    let cache = cache_dir();
    let idx_file = cache.join(format!("{source}.json"));
    if let Ok(text) = fs::read_to_string(&idx_file)
        && let Ok(parsed) = serde_json::from_str::<CatalogIndex>(&text)
        && !parsed.names.is_empty()
    {
        return Ok(parsed);
    }

    let (pkg, prefix) = online_source_meta(source)?;
    let ver_bytes = curl_get(&format!("{JSDELIVR_API}/{pkg}/resolved"))?;
    let ver_json: serde_json::Value = serde_json::from_slice(&ver_bytes)?;
    let version = ver_json
        .get("version")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("missing version in jsDelivr response"))?
        .to_string();

    let flat_bytes = curl_get(&format!("{JSDELIVR_API}/{pkg}@{version}?structure=flat"))?;
    let flat_json: serde_json::Value = serde_json::from_slice(&flat_bytes)?;
    let files = flat_json
        .get("files")
        .and_then(|v| v.as_array())
        .ok_or_else(|| anyhow!("missing files list in jsDelivr response"))?;

    let mut names = Vec::new();
    for entry in files {
        if let Some(full) = entry.get("name").and_then(|v| v.as_str())
            && let Some(rest) = full.strip_prefix(prefix)
            && let Some(stem) = rest.strip_suffix(".svg")
            && !stem.is_empty()
        {
            names.push(stem.to_string());
        }
    }
    names.sort();
    names.dedup();

    let data = CatalogIndex { version, names };
    let _ = fs::create_dir_all(&cache);
    if let Ok(json) = serde_json::to_string(&data) {
        let _ = fs::write(idx_file, json);
    }
    Ok(data)
}

pub fn search_online_icons(query: &str, limit: usize) -> Result<Vec<OnlineIconHit>> {
    let q = query.trim().to_ascii_lowercase().replace(' ', "_");
    let mut hits: Vec<(u8, usize, OnlineIconHit)> = Vec::new();
    for source in ["material", "lucide"] {
        let idx = load_catalog_index(source)?;
        for name in idx.names {
            let norm = name.replace('-', "_");
            if q.is_empty() || norm.contains(&q) {
                let rank = if norm == q {
                    0
                } else if norm.starts_with(&q) {
                    1
                } else {
                    2
                };
                hits.push((
                    rank,
                    name.len(),
                    OnlineIconHit {
                        source: source.to_string(),
                        name,
                    },
                ));
            }
        }
    }
    hits.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.source.cmp(&b.2.source))
            .then_with(|| a.2.name.cmp(&b.2.name))
    });
    Ok(hits.into_iter().take(limit).map(|x| x.2).collect())
}

pub fn fetch_online_icon(source: &str, name: &str) -> Result<String> {
    if name.contains('/') || name.contains('\\') || name.contains("..") {
        bail!("invalid icon name");
    }
    let svg_cache = cache_dir().join(source).join(format!("{name}.svg"));
    if let Ok(cached) = fs::read_to_string(&svg_cache)
        && !cached.trim().is_empty()
    {
        return Ok(cached);
    }
    let (pkg, prefix) = online_source_meta(source)?;
    let idx = load_catalog_index(source)?;
    let bytes = curl_get(&format!("{JSDELIVR_CDN}/{pkg}@{}{prefix}{name}.svg", idx.version))?;
    let svg = String::from_utf8(bytes).context("downloaded SVG is not UTF-8")?;
    if let Some(parent) = svg_cache.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(&svg_cache, &svg);
    Ok(svg)
}

pub fn load_nerd_glyphs() -> Result<Vec<(String, String)>> {
    let cache = cache_dir().join("glyphnames.json");
    if !cache.exists() {
        let bytes = curl_get(GLYPHNAMES_URL)?;
        if let Some(parent) = cache.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&cache, bytes)?;
    }
    let text = fs::read_to_string(&cache)?;
    let map: HashMap<String, serde_json::Value> = serde_json::from_str(&text)?;
    let mut glyphs = Vec::with_capacity(map.len());
    for (k, v) in map {
        if k == "METADATA" {
            continue;
        }
        if let Some(code) = v.get("code").and_then(|c| c.as_str()) {
            glyphs.push((k, code.to_ascii_lowercase()));
        }
    }
    glyphs.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(glyphs)
}

pub fn list_available_icons() -> Vec<StoredIcon> {
    list_available_icons_in(&keys::icons_dir(), &keys::icon_search_dirs())
}

fn list_available_icons_in(user_dir: &Path, dirs: &[PathBuf]) -> Vec<StoredIcon> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for dir in dirs {
        if !dir.is_dir() {
            continue;
        }
        let is_user = dir == user_dir;
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        let mut dir_items = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(file_name) = path.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
                continue;
            };
            let Some(stem) = file_name
                .strip_suffix(".svg")
                .or_else(|| file_name.strip_suffix(".SVG"))
            else {
                continue;
            };
            let key = file_name.to_ascii_lowercase();
            if seen.insert(key) {
                dir_items.push(StoredIcon {
                    name: stem.to_string(),
                    file_name,
                    path,
                    is_user,
                });
            }
        }
        dir_items.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
        out.extend(dir_items);
    }
    out
}

pub fn save_user_icon(name: &str, svg: &str) -> Result<(String, PathBuf)> {
    save_user_icon_in(&keys::icons_dir(), name, svg)
}

fn save_user_icon_in(user_dir: &Path, name: &str, svg: &str) -> Result<(String, PathBuf)> {
    if svg.len() > MAX_SVG_BYTES {
        bail!("SVG exceeds 256 KiB limit ({} bytes)", svg.len());
    }
    usvg::Tree::from_str(svg, &usvg::Options::default())
        .map_err(|e| anyhow!("invalid SVG data: {e}"))?;
    let clean = sanitize_icon_name(name);
    let file_name = format!("{clean}.svg");
    fs::create_dir_all(user_dir).with_context(|| format!("create {}", user_dir.display()))?;
    let dest = user_dir.join(&file_name);
    let tmp = user_dir.join(format!("{file_name}.tmp.{}", std::process::id()));
    let write_res = (|| -> Result<()> {
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp)?;
        f.write_all(svg.as_bytes())?;
        f.sync_all()?;
        fs::rename(&tmp, &dest)?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    write_res?;
    Ok((file_name, dest))
}

pub fn delete_user_icon(file_name: &str) -> Result<()> {
    delete_user_icon_in(&keys::icons_dir(), file_name)
}

fn delete_user_icon_in(user_dir: &Path, file_name: &str) -> Result<()> {
    if file_name.contains('/') || file_name.contains('\\') || file_name.contains("..") {
        bail!("invalid icon file name");
    }
    let path = user_dir.join(file_name);
    if path.is_file() {
        fs::remove_file(&path).with_context(|| format!("remove {}", path.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_glyph_input() {
        assert_eq!(parse_glyph_input("U+f4bc"), "\u{f4bc}");
        assert_eq!(parse_glyph_input("0xf0edf"), "\u{f0edf}");
        assert_eq!(parse_glyph_input("\"f4bc\""), "\u{f4bc}");
        assert_eq!(parse_glyph_input("\\u0041"), "A");
        // Plain ASCII numbers or non-PUA 4-hex words must stay literal
        assert_eq!(parse_glyph_input("2026"), "2026");
        assert_eq!(parse_glyph_input("cafe"), "cafe");
        assert_eq!(parse_glyph_input("A ⏻"), "A ⏻");
    }

    #[test]
    fn test_sanitize_icon_name() {
        assert_eq!(sanitize_icon_name("terminal.svg"), "terminal");
        assert_eq!(sanitize_icon_name("  my icon!.SVG "), "my_icon");
        assert_eq!(sanitize_icon_name("..."), "icon");
        assert_eq!(sanitize_icon_name("foo-bar_1"), "foo-bar_1");
    }

    #[test]
    fn test_rgba_to_svg_ring_with_hole() {
        let w = 24u32;
        let h = 24u32;
        let mut rgba = vec![255u8; (w * h * 4) as usize];
        // Black outer ring [4..20), white hole [9..15)
        for y in 4..20 {
            for x in 4..20 {
                let in_hole = (9..15).contains(&x) && (9..15).contains(&y);
                if !in_hole {
                    let i = ((y * w + x) * 4) as usize;
                    rgba[i] = 0;
                    rgba[i + 1] = 0;
                    rgba[i + 2] = 0;
                    rgba[i + 3] = 255;
                }
            }
        }
        let svg = rgba_to_svg(
            w,
            h,
            &rgba,
            RasterOptions {
                threshold: 128,
                invert: false,
                padding: 2.0,
                turdsize: 1,
                size: 48,
            },
        )
        .expect("ring raster should vectorize cleanly");
        assert!(svg.contains("fill=\"#ffffff\""));
        let px = render_svg_rgba(svg.as_bytes(), 48, 48, true).expect("render SVG");
        // Center pixel (24,24) should stay black (hole), ring pixel (12,24) should be white
        let center_idx = ((24 * 48 + 24) * 4) as usize;
        let ring_idx = ((24 * 48 + 12) * 4) as usize;
        assert!(px[center_idx] < 40, "hole center should be dark, got {}", px[center_idx]);
        assert!(px[ring_idx] > 200, "ring body should be bright, got {}", px[ring_idx]);
    }

    #[test]
    fn test_normalize_svg_material_and_lucide() {
        let material = r##"<svg xmlns="http://www.w3.org/2000/svg" height="24" viewBox="0 -960 960 960" width="24"><title>home</title><path fill="#1f1f1f" d="M240-200h120v-240h240v240h120v-360L480-740 240-560v360Z"/></svg>"##;
        let norm_m = normalize_svg(material, 48, 2.0, true).unwrap();
        assert!(!norm_m.contains("<title>"));
        assert!(!norm_m.contains("#1f1f1f"));
        assert!(norm_m.contains("fill=\"#ffffff\""));
        assert!(render_svg_rgba(norm_m.as_bytes(), 48, 48, false).is_some());

        let lucide = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/></svg>"##;
        let norm_l = normalize_svg(lucide, 32, 2.0, true).unwrap();
        assert!(!norm_l.contains("currentColor"));
        assert!(norm_l.contains("fill=\"none\""));
        assert!(norm_l.contains("stroke=\"#ffffff\""));
        assert!(render_svg_rgba(norm_l.as_bytes(), 32, 32, false).is_some());
    }

    #[test]
    fn test_text_to_svg_renders_valid_svg() {
        let fonts = system_fonts();
        if fonts.is_empty() {
            return;
        }
        let svg = text_to_svg("A", "Sans", false, 2.0, 48).expect("text outline should vectorize");
        let rendered = render_svg_rgba(svg.as_bytes(), 48, 48, false).expect("text SVG should render");
        let lit = rendered.chunks_exact(4).filter(|p| p[3] > 32).count();
        assert!(lit > 40, "expected lit pixels for glyph A, got {lit}");
    }

    #[test]
    fn test_save_and_list_user_icons() {
        let dir = env::temp_dir().join(format!("t2-icon-studio-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#ffffff"><circle cx="12" cy="12" r="8"/></svg>"##;
        let (fname, path) = save_user_icon_in(&dir, "test_circle.svg", svg).unwrap();
        assert_eq!(fname, "test_circle.svg");
        assert!(path.is_file());

        let listed = list_available_icons_in(&dir, &[dir.clone()]);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "test_circle");
        assert!(listed[0].is_user);

        delete_user_icon_in(&dir, &fname).unwrap();
        assert!(!path.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
