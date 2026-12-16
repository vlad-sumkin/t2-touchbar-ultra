// SPDX-License-Identifier: GPL-3.0-or-later

//! GTK4 + Libadwaita Icon Studio integrated into T2 Touchbar Ultra Settings.

use std::{
    cell::{Cell, RefCell},
    fs,
    path::PathBuf,
    rc::Rc,
    sync::Once,
};

use adw::prelude::*;
use gtk4::{self as gtk, gdk, gdk_pixbuf, gio, glib};

use crate::i18n::{I18n, Lang, tr};
use t2_touchbar_ultra::{
    icon_studio::{
        self, ICON_SIZES, MAX_SVG_BYTES, NERD_FONT_NAME, RasterOptions,
    },
    keys,
};

static CSS_ONCE: Once = Once::new();

pub fn install_oled_css() {
    CSS_ONCE.call_once(|| {
        let Some(display) = gdk::Display::default() else {
            return;
        };
        let provider = gtk::CssProvider::new();
        provider.load_from_string(
            "
            .oled-strip {
                background-color: #000000;
                border-radius: 14px;
                border: 1px solid rgba(255, 255, 255, 0.14);
                padding: 7px 10px;
            }
            .oled-key-pill {
                background-color: #14161c;
                color: #dce6ff;
                border-radius: 9px;
                border: 1px solid rgba(220, 230, 255, 0.24);
                min-height: 36px;
                padding: 4px 12px;
            }
            .oled-key-pill:hover {
                background-color: #1d212b;
                border-color: rgba(220, 230, 255, 0.50);
            }
            .oled-preview-box {
                background-color: #000000;
                border-radius: 14px;
                border: 1px solid rgba(255, 255, 255, 0.16);
                padding: 6px;
            }
            ",
        );
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    });
}

pub fn svg_bytes_to_texture(
    svg_bytes: &[u8],
    width: u32,
    height: u32,
    dark_bg: bool,
) -> Option<gdk::MemoryTexture> {
    let rgba = icon_studio::render_svg_rgba(svg_bytes, width, height, dark_bg)?;
    let bytes = glib::Bytes::from_owned(rgba);
    Some(gdk::MemoryTexture::new(
        width as i32,
        height as i32,
        gdk::MemoryFormat::R8g8b8a8Premultiplied,
        &bytes,
        (width as usize) * 4,
    ))
}

fn find_icon_file(name: &str) -> Option<PathBuf> {
    let trimmed = name.trim();
    let stem = trimmed
        .strip_suffix(".svg")
        .or_else(|| trimmed.strip_suffix(".SVG"))
        .unwrap_or(trimmed);
    if stem.is_empty() || stem.contains('/') || stem.contains('\\') || stem.contains("..") {
        return None;
    }
    let target_lower = format!("{}.svg", stem.to_ascii_lowercase());
    for dir in keys::icon_search_dirs() {
        if !dir.is_dir() {
            continue;
        }
        let exact = dir.join(format!("{stem}.svg"));
        if exact.is_file() {
            return Some(exact);
        }
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_file()
                    && let Some(fname) = p.file_name().and_then(|s| s.to_str())
                    && fname.to_ascii_lowercase() == target_lower
                {
                    return Some(p);
                }
            }
        }
    }
    None
}

pub fn load_icon_preview_texture(
    icon_name: Option<&str>,
    label: &str,
    size: u32,
) -> Option<gdk::MemoryTexture> {
    let candidate = icon_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| label.trim());
    let path = find_icon_file(candidate)?;
    let meta = fs::metadata(&path).ok()?;
    if meta.len() > MAX_SVG_BYTES as u64 {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    svg_bytes_to_texture(&bytes, size, size, true)
}

#[derive(Clone)]
struct StudioCtx {
    lang: Lang,
    win: adw::Window,
    toast_overlay: adw::ToastOverlay,
    stack: adw::ViewStack,
    current_svg: Rc<RefCell<Option<String>>>,
    preview_big: gtk::Picture,
    preview_small: gtk::Picture,
    name_row: adw::EntryRow,
    src_path: Rc<RefCell<Option<PathBuf>>>,
    file_row: adw::ActionRow,
    thr_scale: gtk::Scale,
    inv_row: adw::SwitchRow,
    img_pad_scale: gtk::Scale,
    img_size_scale: gtk::Scale,
    turd_scale: gtk::Scale,
    svg_mono_row: adw::SwitchRow,
    text_entry: adw::EntryRow,
    font_row: adw::ComboRow,
    fav_fonts: Rc<RefCell<Vec<String>>>,
    nerd_install_btn: gtk::Button,
    bold_row: adw::SwitchRow,
    text_pad_scale: gtk::Scale,
    text_size_scale: gtk::Scale,
    online_mono_row: adw::SwitchRow,
    online_pad_scale: gtk::Scale,
    online_size_scale: gtk::Scale,
    pending_timer: Rc<RefCell<Option<glib::SourceId>>>,
    search_gen: Rc<Cell<u64>>,
    nerd_glyphs_cache: Rc<RefCell<Option<Vec<(String, String)>>>>,
}

impl StudioCtx {
    fn notify(&self, msg: &str) {
        self.toast_overlay
            .add_toast(adw::Toast::builder().title(msg).timeout(3).build());
    }

    fn set_preview_svg(&self, svg: String) {
        if let Some(big) = svg_bytes_to_texture(svg.as_bytes(), 220, 220, true) {
            self.preview_big.set_paintable(Some(&big));
        }
        if let Some(small) = svg_bytes_to_texture(svg.as_bytes(), 48, 48, true) {
            self.preview_small.set_paintable(Some(&small));
        }
        *self.current_svg.borrow_mut() = Some(svg);
    }

    fn icon_name(&self) -> String {
        icon_studio::sanitize_icon_name(&self.name_row.text())
    }

    fn schedule_render(&self) {
        if let Some(src) = self.pending_timer.borrow_mut().take() {
            src.remove();
        }
        let ctx = self.clone();
        let id = glib::timeout_add_local_once(std::time::Duration::from_millis(160), move || {
            *ctx.pending_timer.borrow_mut() = None;
            ctx.render_active_page();
        });
        *self.pending_timer.borrow_mut() = Some(id);
    }

    fn render_active_page(&self) {
        let Some(page) = self.stack.visible_child_name() else {
            return;
        };
        let res = match page.as_str() {
            "image" => self.render_image_page(),
            "text" => self.render_text_page(),
            _ => return,
        };
        match res {
            Ok(Some(svg)) => self.set_preview_svg(svg),
            Ok(None) => {}
            Err(err) => self.notify(&format!("{err:#}")),
        }
    }
}

impl StudioCtx {
    fn current_font_family(&self) -> String {
        let favs = self.fav_fonts.borrow();
        let idx = self.font_row.selected() as usize;
        favs.get(idx)
            .cloned()
            .unwrap_or_else(|| "Sans".to_string())
    }

    fn refresh_fonts(&self, select_family: Option<&str>) {
        let current = select_family
            .map(str::to_string)
            .unwrap_or_else(|| self.current_font_family());
        let favs = self.fav_fonts.borrow();
        let strs: Vec<&str> = favs.iter().map(String::as_str).collect();
        self.font_row.set_model(Some(&gtk::StringList::new(&strs)));
        if let Some(pos) = favs.iter().position(|f| f == &current) {
            self.font_row.set_selected(pos as u32);
        }
    }

    fn render_image_page(&self) -> anyhow::Result<Option<String>> {
        let guard = self.src_path.borrow();
        let Some(path) = guard.as_ref() else {
            return Ok(None);
        };
        let is_svg = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("svg"));
        if is_svg {
            let raw = fs::read_to_string(path)?;
            let svg = icon_studio::normalize_svg(
                &raw,
                size_from_scale(&self.img_size_scale),
                self.img_pad_scale.value() as f32,
                self.svg_mono_row.is_active(),
            )?;
            return Ok(Some(svg));
        }

        let pix = gdk_pixbuf::Pixbuf::from_file(path)
            .map_err(|e| anyhow::anyhow!("Image load error: {e}"))?;
        let rgba_pix = if pix.n_channels() == 4 {
            pix
        } else {
            pix.add_alpha(false, 0, 0, 0)
                .map_err(|e| anyhow::anyhow!("Alpha conversion error: {e}"))?
        };
        let w = rgba_pix.width() as u32;
        let h = rgba_pix.height() as u32;
        let rowstride = rgba_pix.rowstride() as usize;
        let px_bytes = rgba_pix.read_pixel_bytes();
        let raw = px_bytes.as_ref();
        let mut tight = Vec::with_capacity((w as usize) * (h as usize) * 4);
        for y in 0..(h as usize) {
            let start = y * rowstride;
            tight.extend_from_slice(&raw[start..start + (w as usize) * 4]);
        }
        let svg = icon_studio::rgba_to_svg(
            w,
            h,
            &tight,
            RasterOptions {
                threshold: self.thr_scale.value().round().clamp(1.0, 254.0) as u8,
                invert: self.inv_row.is_active(),
                padding: self.img_pad_scale.value() as f32,
                turdsize: self.turd_scale.value().round().clamp(0.0, 50.0) as usize,
                size: size_from_scale(&self.img_size_scale),
            },
        )?;
        Ok(Some(svg))
    }

    fn render_text_page(&self) -> anyhow::Result<Option<String>> {
        let raw = self.text_entry.text();
        if raw.trim().is_empty() {
            return Ok(None);
        }
        let svg = icon_studio::text_to_svg(
            &raw,
            &self.current_font_family(),
            self.bold_row.is_active(),
            self.text_pad_scale.value() as f32,
            size_from_scale(&self.text_size_scale),
        )?;
        Ok(Some(svg))
    }
}

fn make_slider(lo: f64, hi: f64, step: f64, initial: f64, digits: i32) -> gtk::Scale {
    let s = gtk::Scale::with_range(gtk::Orientation::Horizontal, lo, hi, step);
    s.set_digits(digits);
    s.set_draw_value(true);
    s.set_value(initial);
    s.set_width_request(210);
    s.set_valign(gtk::Align::Center);
    s
}

fn make_size_slider() -> gtk::Scale {
    let s = gtk::Scale::with_range(
        gtk::Orientation::Horizontal,
        0.0,
        (ICON_SIZES.len() - 1) as f64,
        1.0,
    );
    s.set_digits(0);
    s.set_draw_value(true);
    s.set_value_pos(gtk::PositionType::Top);
    s.set_width_request(210);
    s.set_valign(gtk::Align::Center);
    for i in 0..ICON_SIZES.len() {
        s.add_mark(i as f64, gtk::PositionType::Bottom, None);
    }
    s.set_format_value_func(|_, v| {
        let idx = (v.round() as usize).min(ICON_SIZES.len() - 1);
        format!("{} px", ICON_SIZES[idx])
    });
    s.set_value(0.0);
    s
}

fn size_from_scale(scale: &gtk::Scale) -> u32 {
    let idx = (scale.value().round() as usize).min(ICON_SIZES.len() - 1);
    ICON_SIZES[idx]
}

fn wrap_row(title: &str, subtitle: Option<&str>, suffix: &impl IsA<gtk::Widget>) -> adw::ActionRow {
    let row = adw::ActionRow::builder().title(title).build();
    if let Some(sub) = subtitle {
        row.set_subtitle(sub);
    }
    row.add_suffix(suffix);
    row
}

fn wrap_page(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    let inner = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    inner.append(child);
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .hexpand(true)
        .vexpand(true)
        .child(&inner)
        .build()
}

fn build_image_page(ctx: &StudioCtx) -> gtk::ScrolledWindow {
    let l = ctx.lang;
    let group = adw::PreferencesGroup::builder()
        .title(tr(l, "Векторизация изображения или SVG", "Vectorize Image or Normalize SVG"))
        .description(tr(
            l,
            "Поддерживаются PNG, JPG, WebP и SVG. Внешний potrace опционален — встроен быстрый Rust-трассировщик.",
            "Supports PNG, JPG, WebP, and SVG. Built-in Rust vectorizer works with zero extra tools (uses potrace if installed).",
        ))
        .build();

    let open_btn = gtk::Button::builder()
        .label(tr(l, "Открыть…", "Open…"))
        .valign(gtk::Align::Center)
        .build();
    ctx.file_row.add_suffix(&open_btn);
    group.add(&ctx.file_row);

    ctx.svg_mono_row.set_visible(false);
    let thr_row = wrap_row(tr(l, "Порог (Threshold)", "Threshold"), None, &ctx.thr_scale);
    let turd_row = wrap_row(
        tr(l, "Фильтр шума (px)", "Speckle filter (px)"),
        None,
        &ctx.turd_scale,
    );
    let pad_row = wrap_row(tr(l, "Отступ", "Padding"), None, &ctx.img_pad_scale);
    let size_row = wrap_row(
        tr(l, "Размер SVG", "SVG Size"),
        Some(tr(l, "Сторона viewBox (px)", "Canvas side length (px)")),
        &ctx.img_size_scale,
    );

    group.add(&ctx.svg_mono_row);
    group.add(&thr_row);
    group.add(&ctx.inv_row);
    group.add(&pad_row);
    group.add(&size_row);
    group.add(&turd_row);

    open_btn.connect_clicked({
        let ctx = ctx.clone();
        let thr_row = thr_row.clone();
        let turd_row = turd_row.clone();
        move |_| {
            let l = ctx.lang;
            let filter = gtk::FileFilter::new();
            filter.set_name(Some(tr(l, "Изображения и SVG", "Images & SVG")));
            filter.add_mime_type("image/*");
            filter.add_pattern("*.svg");
            let filters = gio::ListStore::new::<gtk::FileFilter>();
            filters.append(&filter);
            let dlg = gtk::FileDialog::builder()
                .title(tr(l, "Выбрать изображение или SVG", "Open Image or SVG"))
                .filters(&filters)
                .build();
            let parent_win = ctx.win.clone();
            let ctx = ctx.clone();
            let thr_row = thr_row.clone();
            let turd_row = turd_row.clone();
            dlg.open(Some(&parent_win), None::<&gio::Cancellable>, move |res| {
                let Ok(file) = res else { return };
                let Some(path) = file.path() else { return };
                if let Some(fname) = path.file_name().and_then(|s| s.to_str()) {
                    ctx.file_row.set_subtitle(fname);
                }
                if ctx.name_row.text().trim().is_empty()
                    && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                {
                    ctx.name_row.set_text(&icon_studio::sanitize_icon_name(stem));
                }
                let is_svg = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("svg"));
                ctx.svg_mono_row.set_visible(is_svg);
                thr_row.set_visible(!is_svg);
                ctx.inv_row.set_visible(!is_svg);
                turd_row.set_visible(!is_svg);
                *ctx.src_path.borrow_mut() = Some(path);
                ctx.schedule_render();
            });
        }
    });

    for s in [&ctx.thr_scale, &ctx.img_pad_scale, &ctx.img_size_scale, &ctx.turd_scale] {
        let c = ctx.clone();
        s.connect_value_changed(move |_| c.schedule_render());
    }
    ctx.inv_row.connect_active_notify({
        let c = ctx.clone();
        move |_| c.schedule_render()
    });
    ctx.svg_mono_row.connect_active_notify({
        let c = ctx.clone();
        move |_| c.schedule_render()
    });

    wrap_page(&group)
}

fn build_text_page(ctx: &StudioCtx) -> gtk::ScrolledWindow {
    let l = ctx.lang;
    let group = adw::PreferencesGroup::builder()
        .title(tr(l, "Текст, символ или глиф Nerd Fonts", "Text, Symbol or Nerd Font Glyph"))
        .description(tr(
            l,
            "Например: «A», «⏻», символ Nerd Font или hex-код вроде f4bc / U+f4bc",
            "Examples: \"A\", \"⏻\", a pasted Nerd Font glyph, or hex code like f4bc / U+f4bc",
        ))
        .build();

    group.add(&ctx.text_entry);

    ctx.nerd_install_btn.set_valign(gtk::Align::Center);
    ctx.nerd_install_btn.add_css_class("flat");
    ctx.nerd_install_btn.set_tooltip_text(Some(tr(
        l,
        "Установить JetBrainsMono Nerd Font",
        "Install JetBrainsMono Nerd Font",
    )));
    ctx.nerd_install_btn
        .set_visible(!icon_studio::is_nerd_font_installed());

    let manage_fonts_btn = gtk::Button::builder()
        .icon_name("list-add-symbolic")
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .tooltip_text(tr(l, "Управление шрифтами", "Manage system fonts"))
        .build();

    ctx.font_row.add_suffix(&ctx.nerd_install_btn);
    ctx.font_row.add_suffix(&manage_fonts_btn);
    ctx.refresh_fonts(None);
    group.add(&ctx.font_row);
    group.add(&ctx.bold_row);
    group.add(&wrap_row(tr(l, "Отступ", "Padding"), None, &ctx.text_pad_scale));
    group.add(&wrap_row(
        tr(l, "Размер SVG", "SVG Size"),
        Some(tr(l, "Сторона viewBox (px)", "Canvas side length (px)")),
        &ctx.text_size_scale,
    ));

    let glyph_btn = gtk::Button::builder()
        .label(tr(l, "Поиск глифов…", "Search Glyphs…"))
        .valign(gtk::Align::Center)
        .css_classes(["suggested-action"])
        .build();
    let cheat_link = gtk::LinkButton::builder()
        .uri("https://www.nerdfonts.com/cheat-sheet")
        .label("Web")
        .valign(gtk::Align::Center)
        .build();
    let glyph_row = wrap_row(
        tr(l, "Каталог Nerd Fonts", "Nerd Font Glyphs"),
        Some(tr(
            l,
            "Поиск по 10 000+ системных иконок (f4bc, wifi, cpu…)",
            "Browse searchable Nerd Font glyphs (f4bc, wifi, cpu…)",
        )),
        &glyph_btn,
    );
    glyph_row.add_suffix(&cheat_link);
    group.add(&glyph_row);

    ctx.text_entry.connect_changed({
        let c = ctx.clone();
        move |_| c.schedule_render()
    });
    ctx.font_row.connect_selected_notify({
        let c = ctx.clone();
        move |_| c.schedule_render()
    });
    ctx.bold_row.connect_active_notify({
        let c = ctx.clone();
        move |_| c.schedule_render()
    });
    for s in [&ctx.text_pad_scale, &ctx.text_size_scale] {
        let c = ctx.clone();
        s.connect_value_changed(move |_| c.schedule_render());
    }

    manage_fonts_btn.connect_clicked({
        let c = ctx.clone();
        move |_| open_fonts_dialog(&c)
    });
    ctx.nerd_install_btn.connect_clicked({
        let c = ctx.clone();
        move |btn| {
            btn.set_sensitive(false);
            c.notify(tr(
                c.lang,
                "Загрузка JetBrainsMono Nerd Font…",
                "Downloading JetBrainsMono Nerd Font…",
            ));
            let c = c.clone();
            glib::MainContext::default().spawn_local(async move {
                let res = gio::spawn_blocking(icon_studio::install_jetbrains_nerd_font)
                    .await
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("install task panicked")));
                match res {
                    Ok(()) => {
                        c.nerd_install_btn.set_visible(false);
                        {
                            let mut favs = c.fav_fonts.borrow_mut();
                            if !favs.iter().any(|f| f == NERD_FONT_NAME) {
                                favs.push(NERD_FONT_NAME.to_string());
                                let _ = icon_studio::save_font_favorites(&favs);
                            }
                        }
                        c.refresh_fonts(Some(NERD_FONT_NAME));
                        c.bold_row.set_active(false);
                        c.notify(tr(
                            c.lang,
                            "JetBrainsMono Nerd Font установлен",
                            "JetBrainsMono Nerd Font installed",
                        ));
                    }
                    Err(e) => {
                        c.nerd_install_btn.set_sensitive(true);
                        c.notify(&format!(
                            "{}: {e}",
                            tr(c.lang, "Ошибка загрузки", "Download failed")
                        ));
                    }
                }
            });
        }
    });
    glyph_btn.connect_clicked({
        let c = ctx.clone();
        move |_| open_glyphs_dialog(&c)
    });

    wrap_page(&group)
}

fn open_fonts_dialog(ctx: &StudioCtx) {
    let l = ctx.lang;
    let dlg = adw::Window::builder()
        .title(tr(l, "Управление шрифтами", "Manage Fonts"))
        .transient_for(&ctx.win)
        .modal(true)
        .default_width(440)
        .default_height(560)
        .build();

    let search = gtk::SearchEntry::builder()
        .placeholder_text(tr(l, "Поиск шрифта…", "Search font…"))
        .build();
    let lb = gtk::ListBox::builder()
        .css_classes(["boxed-list"])
        .selection_mode(gtk::SelectionMode::None)
        .build();

    let rows: Rc<RefCell<Vec<(String, adw::SwitchRow)>>> = Rc::new(RefCell::new(Vec::new()));
    for fam in icon_studio::system_fonts() {
        let active = ctx.fav_fonts.borrow().iter().any(|f| f == &fam);
        let row = adw::SwitchRow::builder()
            .title(glib::markup_escape_text(&fam))
            .active(active)
            .build();
        let fam_clone = fam.clone();
        let ctx_clone = ctx.clone();
        row.connect_active_notify(move |r| {
            let mut favs = ctx_clone.fav_fonts.borrow_mut();
            if r.is_active() {
                if !favs.iter().any(|f| f == &fam_clone) {
                    favs.push(fam_clone.clone());
                }
            } else if favs.iter().any(|f| f == &fam_clone) {
                if favs.len() <= 1 {
                    r.set_active(true);
                    return;
                }
                favs.retain(|f| f != &fam_clone);
            }
            let _ = icon_studio::save_font_favorites(&favs);
            drop(favs);
            ctx_clone.refresh_fonts(None);
        });
        lb.append(&row);
        rows.borrow_mut().push((fam, row));
    }

    search.connect_search_changed({
        let rows = rows.clone();
        move |s| {
            let q = s.text().to_ascii_lowercase();
            for (fam, r) in rows.borrow().iter() {
                r.set_visible(q.is_empty() || fam.to_ascii_lowercase().contains(&q));
            }
        }
    });

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    content.append(&gtk::Label::builder()
        .label(tr(
            l,
            "Отмеченные шрифты отображаются в списке выбора.",
            "Enabled fonts appear in the font selector.",
        ))
        .css_classes(["dim-label"])
        .xalign(0.0)
        .build());
    content.append(&search);
    content.append(
        &gtk::ScrolledWindow::builder()
            .child(&lb)
            .vexpand(true)
            .build(),
    );

    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&adw::HeaderBar::new());
    tv.set_content(Some(&content));
    dlg.set_content(Some(&tv));
    dlg.present();
}

fn open_glyphs_dialog(ctx: &StudioCtx) {
    if ctx.nerd_glyphs_cache.borrow().is_some() {
        show_glyphs_picker(ctx);
        return;
    }
    ctx.notify(tr(
        ctx.lang,
        "Загрузка базы глифов Nerd Fonts…",
        "Loading Nerd Fonts glyph database…",
    ));
    let ctx = ctx.clone();
    glib::MainContext::default().spawn_local(async move {
        let res = gio::spawn_blocking(icon_studio::load_nerd_glyphs)
            .await
            .unwrap_or_else(|_| Err(anyhow::anyhow!("glyph load task panicked")));
        match res {
            Ok(list) => {
                *ctx.nerd_glyphs_cache.borrow_mut() = Some(list);
                show_glyphs_picker(&ctx);
            }
            Err(e) => ctx.notify(&format!(
                "{}: {e}",
                tr(ctx.lang, "Не удалось загрузить", "Failed to load")
            )),
        }
    });
}

fn show_glyphs_picker(ctx: &StudioCtx) {
    let l = ctx.lang;
    let dlg = adw::Window::builder()
        .title(tr(l, "Глифы Nerd Fonts", "Nerd Font Glyphs"))
        .transient_for(&ctx.win)
        .modal(true)
        .default_width(480)
        .default_height(600)
        .build();

    let search = gtk::SearchEntry::builder()
        .placeholder_text(tr(
            l,
            "Поиск: wifi, cpu, volume, f4bc…",
            "Search: wifi, cpu, volume, f4bc…",
        ))
        .build();
    let info = gtk::Label::builder()
        .css_classes(["dim-label"])
        .xalign(0.0)
        .build();
    let lb = gtk::ListBox::builder()
        .css_classes(["boxed-list"])
        .valign(gtk::Align::Start)
        .selection_mode(gtk::SelectionMode::None)
        .build();

    let populate = {
        let ctx = ctx.clone();
        let lb = lb.clone();
        let info = info.clone();
        let dlg = dlg.clone();
        move |q_raw: &str| {
            while let Some(c) = lb.first_child() {
                lb.remove(&c);
            }
            let guard = ctx.nerd_glyphs_cache.borrow();
            let Some(all) = guard.as_ref() else { return };
            let q = q_raw.trim().to_ascii_lowercase();
            if q.len() < 2 {
                info.set_text(
                    &tr(l, "{} глифов — введите от 2 символов", "{} glyphs — enter 2+ characters")
                        .replace("{}", &all.len().to_string()),
                );
                return;
            }
            let hits: Vec<_> = all
                .iter()
                .filter(|(n, code)| n.to_ascii_lowercase().contains(&q) || code == &q)
                .take(150)
                .collect();
            info.set_text(&format!("{} ({})", tr(l, "Найдено", "Matches"), hits.len()));
            for (name, code) in hits {
                let Ok(cp) = u32::from_str_radix(code, 16) else { continue };
                let Some(ch) = char::from_u32(cp) else { continue };
                let row = adw::ActionRow::builder()
                    .title(glib::markup_escape_text(name))
                    .subtitle(code.as_str())
                    .activatable(true)
                    .build();
                let glyph_lbl = gtk::Label::builder().width_chars(2).build();
                glyph_lbl.set_markup(&format!(
                    "<span font_family=\"{NERD_FONT_NAME}\" size=\"22pt\">{}</span>",
                    glib::markup_escape_text(&ch.to_string())
                ));
                row.add_prefix(&glyph_lbl);
                let c = ctx.clone();
                let d = dlg.clone();
                let gname = name.replace('-', "_");
                row.connect_activated(move |_| {
                    c.text_entry.set_text(&ch.to_string());
                    if c.fav_fonts.borrow().iter().any(|f| f == NERD_FONT_NAME) {
                        c.refresh_fonts(Some(NERD_FONT_NAME));
                    } else {
                        c.notify(tr(
                            c.lang,
                            "Совет: установите JetBrainsMono Nerd Font (⬇) или используйте U+hex",
                            "Tip: install JetBrainsMono Nerd Font (⬇) for best glyph outlines",
                        ));
                    }
                    c.bold_row.set_active(false);
                    if c.name_row.text().trim().is_empty() {
                        c.name_row.set_text(&gname);
                    }
                    d.close();
                });
                lb.append(&row);
            }
        }
    };

    search.connect_search_changed({
        let populate = populate.clone();
        move |s| populate(&s.text())
    });
    populate("");

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    content.append(&search);
    content.append(&info);
    content.append(
        &gtk::ScrolledWindow::builder()
            .child(&lb)
            .vexpand(true)
            .build(),
    );

    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&adw::HeaderBar::new());
    tv.set_content(Some(&content));
    dlg.set_content(Some(&tv));
    dlg.present();
    search.grab_focus();
}

fn build_online_page(ctx: &StudioCtx) -> gtk::Box {
    let l = ctx.lang;
    let outer = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .hexpand(true)
        .vexpand(true)
        .build();

    let opts_group = adw::PreferencesGroup::new();
    opts_group.add(&ctx.online_mono_row);
    opts_group.add(&wrap_row(tr(l, "Отступ", "Padding"), None, &ctx.online_pad_scale));
    opts_group.add(&wrap_row(
        tr(l, "Размер SVG", "SVG Size"),
        None,
        &ctx.online_size_scale,
    ));
    outer.append(&opts_group);

    let search = gtk::SearchEntry::builder()
        .placeholder_text(tr(
            l,
            "Поиск Material & Lucide: terminal, battery, wifi…",
            "Search Material & Lucide: terminal, battery, wifi…",
        ))
        .build();
    let status_lbl = gtk::Label::builder()
        .label(tr(
            l,
            "Введите запрос (например terminal, camera, wifi) — поиск онлайн через jsDelivr",
            "Type a keyword (e.g. terminal, camera, wifi) to search Material & Lucide online",
        ))
        .css_classes(["dim-label"])
        .xalign(0.0)
        .wrap(true)
        .build();
    let list = gtk::ListBox::builder()
        .css_classes(["boxed-list"])
        .valign(gtk::Align::Start)
        .selection_mode(gtk::SelectionMode::None)
        .build();

    outer.append(&search);
    outer.append(&status_lbl);
    outer.append(
        &gtk::ScrolledWindow::builder()
            .child(&list)
            .vexpand(true)
            .build(),
    );

    let online_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    search.connect_search_changed({
        let ctx = ctx.clone();
        let list = list.clone();
        let status_lbl = status_lbl.clone();
        let online_timer = online_timer.clone();
        move |entry| {
            if let Some(src) = online_timer.borrow_mut().take() {
                src.remove();
            }
            let query = entry.text().trim().to_string();
            if query.len() < 2 {
                while let Some(c) = list.first_child() {
                    list.remove(&c);
                }
                status_lbl.set_label(tr(
                    ctx.lang,
                    "Введите минимум 2 символа для поиска",
                    "Enter at least 2 characters to search",
                ));
                return;
            }
            let seq = ctx.search_gen.get().wrapping_add(1);
            ctx.search_gen.set(seq);
            let ctx = ctx.clone();
            let list = list.clone();
            let status_lbl = status_lbl.clone();
            let online_timer_inner = online_timer.clone();
            let id = glib::timeout_add_local_once(std::time::Duration::from_millis(280), move || {
                *online_timer_inner.borrow_mut() = None;
                status_lbl.set_label(tr(ctx.lang, "Поиск иконок…", "Searching icons…"));
                let q_run = query.clone();
                let ctx = ctx.clone();
                let list = list.clone();
                let status_lbl = status_lbl.clone();
                glib::MainContext::default().spawn_local(async move {
                    let res =
                        gio::spawn_blocking(move || icon_studio::search_online_icons(&q_run, 100))
                            .await
                            .unwrap_or_else(|_| Err(anyhow::anyhow!("search panicked")));
                    if ctx.search_gen.get() != seq {
                        return;
                    }
                    while let Some(c) = list.first_child() {
                        list.remove(&c);
                    }
                    match res {
                        Ok(hits) => {
                            status_lbl.set_label(&format!(
                                "{}: {}",
                                tr(ctx.lang, "Найдено", "Results"),
                                hits.len()
                            ));
                            for hit in hits {
                                let row = adw::ActionRow::builder()
                                    .title(glib::markup_escape_text(&hit.name))
                                    .subtitle(if hit.source == "material" {
                                        "Material Symbols"
                                    } else {
                                        "Lucide Icons"
                                    })
                                    .activatable(true)
                                    .build();
                                let ctx_click = ctx.clone();
                                let src = hit.source.clone();
                                let name = hit.name.clone();
                                row.connect_activated(move |_| {
                                    let ctx_dl = ctx_click.clone();
                                    let s_dl = src.clone();
                                    let n_dl = name.clone();
                                    ctx_dl.notify(tr(
                                        ctx_dl.lang,
                                        "Загрузка SVG…",
                                        "Downloading SVG…",
                                    ));
                                    glib::MainContext::default().spawn_local(async move {
                                        let size = size_from_scale(&ctx_dl.online_size_scale);
                                        let pad = ctx_dl.online_pad_scale.value() as f32;
                                        let mono = ctx_dl.online_mono_row.is_active();
                                        let n_norm = n_dl.clone();
                                        let fetched = gio::spawn_blocking(move || {
                                            let raw = icon_studio::fetch_online_icon(&s_dl, &n_dl)?;
                                            icon_studio::normalize_svg(&raw, size, pad, mono)
                                        })
                                        .await
                                        .unwrap_or_else(|_| Err(anyhow::anyhow!("fetch panicked")));
                                        match fetched {
                                            Ok(svg) => {
                                                ctx_dl.name_row.set_text(
                                                    &icon_studio::sanitize_icon_name(&n_norm),
                                                );
                                                ctx_dl.set_preview_svg(svg);
                                            }
                                            Err(e) => ctx_dl.notify(&format!("{e:#}")),
                                        }
                                    });
                                });
                                list.append(&row);
                            }
                        }
                        Err(e) => status_lbl.set_label(&format!("{e:#}")),
                    }
                });
            });
            *online_timer.borrow_mut() = Some(id);
        }
    });

    outer
}

fn build_library_page(ctx: &StudioCtx) -> (gtk::Box, Rc<dyn Fn()>) {
    let l = ctx.lang;
    let outer = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .hexpand(true)
        .vexpand(true)
        .build();

    let header_lbl = gtk::Label::builder()
        .label(tr(
            l,
            "Доступные SVG-иконки из пользовательской и системных папок:",
            "Available SVG icons from user and system directories:",
        ))
        .css_classes(["dim-label"])
        .xalign(0.0)
        .wrap(true)
        .build();
    let list = gtk::ListBox::builder()
        .css_classes(["boxed-list"])
        .valign(gtk::Align::Start)
        .selection_mode(gtk::SelectionMode::None)
        .build();
    outer.append(&header_lbl);
    outer.append(
        &gtk::ScrolledWindow::builder()
            .child(&list)
            .vexpand(true)
            .build(),
    );

    let refresh: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    let refresh_fn: Rc<dyn Fn()> = Rc::new({
        let ctx = ctx.clone();
        let list = list.clone();
        let refresh_slot = refresh.clone();
        move || {
            while let Some(c) = list.first_child() {
                list.remove(&c);
            }
            for item in icon_studio::list_available_icons() {
                let row = adw::ActionRow::builder()
                    .title(glib::markup_escape_text(&item.file_name))
                    .subtitle(if item.is_user {
                        tr(l, "Пользовательская (~/.config/t2-touchbar-ultra/icons)", "User library (~/.config/t2-touchbar-ultra/icons)")
                    } else {
                        tr(l, "Системная (/usr/share/t2-touchbar-ultra/icons)", "System library (/usr/share/t2-touchbar-ultra/icons)")
                    })
                    .activatable(true)
                    .build();
                if let Ok(bytes) = fs::read(&item.path)
                    && let Some(tex) = svg_bytes_to_texture(&bytes, 30, 30, true)
                {
                    let pic = gtk::Picture::for_paintable(&tex);
                    pic.set_size_request(30, 30);
                    pic.add_css_class("oled-preview-box");
                    row.add_prefix(&pic);
                }
                let ctx_pick = ctx.clone();
                let p_pick = item.path.clone();
                let n_pick = item.name.clone();
                row.connect_activated(move |_| {
                    if let Ok(svg) = fs::read_to_string(&p_pick) {
                        ctx_pick.name_row.set_text(&n_pick);
                        ctx_pick.set_preview_svg(svg);
                    }
                });
                if item.is_user {
                    let del = gtk::Button::builder()
                        .icon_name("user-trash-symbolic")
                        .css_classes(["flat", "destructive-action"])
                        .valign(gtk::Align::Center)
                        .tooltip_text(tr(l, "Удалить иконку", "Delete icon"))
                        .build();
                    let fname = item.file_name.clone();
                    let ctx_del = ctx.clone();
                    let slot_del = refresh_slot.clone();
                    del.connect_clicked(move |_| {
                        if let Err(e) = icon_studio::delete_user_icon(&fname) {
                            ctx_del.notify(&format!("{e:#}"));
                        } else if let Some(cb) = slot_del.borrow().as_ref() {
                            cb();
                        }
                    });
                    row.add_suffix(&del);
                }
                list.append(&row);
            }
        }
    });
    *refresh.borrow_mut() = Some(refresh_fn.clone());
    refresh_fn();
    (outer, refresh_fn)
}

pub fn open_icon_studio(
    parent: Option<&gtk::Window>,
    i18n: &I18n,
    initial_name: Option<&str>,
    target_button_label: Option<&str>,
    on_apply: Rc<dyn Fn(String)>,
) {
    install_oled_css();
    let l = i18n.lang();
    let title = if let Some(btn_lbl) = target_button_label.filter(|s| !s.trim().is_empty()) {
        format!("{} — {}", tr(l, "Студия иконок", "Icon Studio"), btn_lbl)
    } else {
        tr(l, "Студия иконок Touch Bar", "Touch Bar Icon Studio").to_string()
    };

    let mut win_builder = adw::Window::builder()
        .title(&title)
        .modal(true)
        .default_width(920)
        .default_height(640);
    if let Some(p) = parent {
        win_builder = win_builder.transient_for(p);
    }
    let win = win_builder.build();

    let stack = adw::ViewStack::builder().hexpand(true).vexpand(true).build();
    let preview_big = gtk::Picture::builder()
        .content_fit(gtk::ContentFit::Contain)
        .build();
    preview_big.set_size_request(220, 220);
    let preview_small = gtk::Picture::builder()
        .content_fit(gtk::ContentFit::Contain)
        .build();
    preview_small.set_size_request(48, 48);

    let initial_clean_name = initial_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| target_button_label.map(str::trim).filter(|s| !s.is_empty()))
        .map(icon_studio::sanitize_icon_name)
        .unwrap_or_default();

    let name_row = adw::EntryRow::builder()
        .title(tr(l, "Имя иконки", "Icon name"))
        .text(&initial_clean_name)
        .build();

    let fav_fonts = Rc::new(RefCell::new(icon_studio::load_font_favorites()));
    let ctx = StudioCtx {
        lang: l,
        win: win.clone(),
        toast_overlay: adw::ToastOverlay::new(),
        stack: stack.clone(),
        current_svg: Rc::new(RefCell::new(None)),
        preview_big: preview_big.clone(),
        preview_small: preview_small.clone(),
        name_row: name_row.clone(),
        src_path: Rc::new(RefCell::new(None)),
        file_row: adw::ActionRow::builder()
            .title(tr(l, "Файл", "File"))
            .subtitle(tr(l, "файл не выбран", "no file chosen"))
            .build(),
        thr_scale: make_slider(1.0, 254.0, 1.0, 128.0, 0),
        inv_row: adw::SwitchRow::builder()
            .title(tr(l, "Инвертировать", "Invert"))
            .subtitle(tr(
                l,
                "Светлое изображение на тёмном фоне",
                "Light motif on dark background",
            ))
            .build(),
        img_pad_scale: make_slider(0.0, 6.0, 0.5, 2.0, 1),
        img_size_scale: make_size_slider(),
        turd_scale: make_slider(0.0, 50.0, 1.0, 2.0, 0),
        svg_mono_row: adw::SwitchRow::builder()
            .title(tr(l, "Белый монохром", "Monochrome white"))
            .subtitle(tr(
                l,
                "Перекрасить SVG под цвет темы Touch Bar",
                "Recolor SVG so it adopts active Touch Bar theme color",
            ))
            .active(true)
            .build(),
        text_entry: adw::EntryRow::builder()
            .title(tr(l, "Текст / Глиф / Код", "Text / Glyph / Code"))
            .build(),
        font_row: adw::ComboRow::builder()
            .title(tr(l, "Шрифт", "Font"))
            .enable_search(true)
            .build(),
        fav_fonts,
        nerd_install_btn: gtk::Button::from_icon_name("folder-download-symbolic"),
        bold_row: adw::SwitchRow::builder()
            .title(tr(l, "Жирный", "Bold"))
            .active(true)
            .build(),
        text_pad_scale: make_slider(0.0, 6.0, 0.5, 2.0, 1),
        text_size_scale: make_size_slider(),
        online_mono_row: adw::SwitchRow::builder()
            .title(tr(l, "Белый монохром", "Monochrome white"))
            .active(true)
            .build(),
        online_pad_scale: make_slider(0.0, 6.0, 0.5, 2.0, 1),
        online_size_scale: make_size_slider(),
        pending_timer: Rc::new(RefCell::new(None)),
        search_gen: Rc::new(Cell::new(0)),
        nerd_glyphs_cache: Rc::new(RefCell::new(None)),
    };

    stack.add_titled_with_icon(
        &build_image_page(&ctx),
        Some("image"),
        tr(l, "Изображение → SVG", "Image → SVG"),
        "image-x-generic-symbolic",
    );
    stack.add_titled_with_icon(
        &build_text_page(&ctx),
        Some("text"),
        tr(l, "Текст / Глиф → SVG", "Text / Glyph → SVG"),
        "insert-text-symbolic",
    );
    stack.add_titled_with_icon(
        &build_online_page(&ctx),
        Some("online"),
        tr(l, "Онлайн-иконки", "Online Icons"),
        "system-search-symbolic",
    );
    let (lib_widget, _refresh_lib) = build_library_page(&ctx);
    stack.add_titled_with_icon(
        &lib_widget,
        Some("library"),
        tr(l, "Мои иконки", "My Icons"),
        "view-grid-symbolic",
    );

    stack.connect_visible_child_notify({
        let c = ctx.clone();
        move |_| c.schedule_render()
    });

    // Preload current icon if found on disk
    if let Some(lookup_name) = initial_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| target_button_label.map(str::trim).filter(|s| !s.is_empty()))
        && let Some(existing_path) = find_icon_file(lookup_name)
        && let Ok(raw_svg) = fs::read_to_string(&existing_path)
    {
        ctx.set_preview_svg(raw_svg);
    }

    // Right preview panel
    let right_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .valign(gtk::Align::Start)
        .width_request(252)
        .build();

    let big_wrap = gtk::Box::builder().css_classes(["oled-preview-box"]).build();
    big_wrap.append(&preview_big);
    right_box.append(&big_wrap);

    let small_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(10)
        .valign(gtk::Align::Center)
        .build();
    let small_wrap = gtk::Box::builder().css_classes(["oled-preview-box"]).build();
    small_wrap.append(&preview_small);
    small_row.append(&small_wrap);
    small_row.append(
        &gtk::Label::builder()
            .label(tr(l, "Размер на Touch Bar", "Touch Bar size"))
            .css_classes(["dim-label"])
            .build(),
    );
    right_box.append(&small_row);

    let copy_btn = gtk::Button::builder()
        .icon_name("edit-copy-symbolic")
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .tooltip_text(tr(l, "Скопировать строку для keys.toml", "Copy keys.toml line"))
        .build();
    copy_btn.connect_clicked({
        let ctx = ctx.clone();
        move |_| {
            let line = format!("icon = \"{}.svg\"", ctx.icon_name());
            if let Some(display) = gdk::Display::default() {
                display.clipboard().set_text(&line);
            }
            ctx.notify(&format!("{}: {line}", tr(l, "Скопировано", "Copied")));
        }
    });
    name_row.add_suffix(&copy_btn);
    let name_list = gtk::ListBox::builder()
        .css_classes(["boxed-list"])
        .selection_mode(gtk::SelectionMode::None)
        .build();
    name_list.append(&name_row);
    right_box.append(&name_list);

    let export_btn = gtk::Button::builder()
        .label(tr(l, "Экспорт в файл…", "Export SVG…"))
        .build();
    export_btn.connect_clicked({
        let ctx = ctx.clone();
        move |_| {
            let Some(svg_data) = ctx.current_svg.borrow().clone() else {
                ctx.notify(tr(l, "Сначала выберите или создайте SVG", "Generate or select an SVG first"));
                return;
            };
            let dlg = gtk::FileDialog::builder()
                .title(tr(l, "Сохранить SVG", "Export SVG"))
                .initial_name(format!("{}.svg", ctx.icon_name()))
                .build();
            let parent_win = ctx.win.clone();
            let c = ctx.clone();
            dlg.save(Some(&parent_win), None::<&gio::Cancellable>, move |res| {
                let Ok(file) = res else { return };
                let Some(path) = file.path() else { return };
                match fs::write(&path, svg_data) {
                    Ok(()) => c.notify(&format!(
                        "{}: {}",
                        tr(l, "Сохранено", "Saved"),
                        path.file_name().and_then(|s| s.to_str()).unwrap_or("")
                    )),
                    Err(e) => c.notify(&format!("{e:#}")),
                }
            });
        }
    });

    let apply_btn = gtk::Button::builder()
        .label(if target_button_label.is_some() {
            tr(l, "Применить к кнопке", "Apply to Button")
        } else {
            tr(l, "Сохранить в Touch Bar", "Add to Touch Bar")
        })
        .css_classes(["suggested-action"])
        .build();
    apply_btn.connect_clicked({
        let ctx = ctx.clone();
        let on_apply = on_apply.clone();
        let standalone = target_button_label.is_none();
        move |_| {
            let Some(svg) = ctx.current_svg.borrow().clone() else {
                ctx.notify(tr(l, "Сначала выберите или создайте SVG", "Generate or select an SVG first"));
                return;
            };
            let name = ctx.icon_name();
            match icon_studio::save_user_icon(&name, &svg) {
                Ok((file_name, _path)) => {
                    if standalone
                        && let Some(display) = gdk::Display::default()
                    {
                        display
                            .clipboard()
                            .set_text(&format!("icon = \"{file_name}\""));
                    }
                    on_apply(file_name);
                    ctx.win.close();
                }
                Err(e) => ctx.notify(&format!("{e:#}")),
            }
        }
    });

    right_box.append(&export_btn);
    right_box.append(&apply_btn);

    let body = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(20)
        .margin_top(14)
        .margin_bottom(14)
        .margin_start(14)
        .margin_end(14)
        .build();
    body.append(&stack);
    body.append(&right_box);

    let header = adw::HeaderBar::new();
    let switcher = adw::ViewSwitcher::builder()
        .stack(&stack)
        .policy(adw::ViewSwitcherPolicy::Wide)
        .build();
    header.set_title_widget(Some(&switcher));

    ctx.toast_overlay.set_child(Some(&body));
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&ctx.toast_overlay));
    win.set_content(Some(&toolbar));
    win.present();
}
