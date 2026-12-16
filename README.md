<div align="center">

<img src="assets/icons/hicolor/scalable/apps/org.t2touchbarultra.gtk.svg" width="116" height="116" alt="T2 Touchbar Ultra" />

# ✨ T2 Touchbar Ultra
### Event-Driven OLED Touch Bar Daemon, Force Touch Mechanical Keyboard Haptics & Settings Studio for Apple T2 MacBooks on Niri + Noctalia Shell

[![Rust](https://img.shields.io/badge/Rust-2024_Edition-orange?style=for-the-badge&logo=rust)](https://www.rust-lang.org/)
[![GTK4 + Libadwaita](https://img.shields.io/badge/Settings_UI-GTK4_%2B_Libadwaita-3584e4?style=for-the-badge&logo=gnome)](https://gtk.org/)
[![Niri + Noctalia](https://img.shields.io/badge/Desktop-Niri_%2B_Noctalia-22c55e?style=for-the-badge)](#)
[![HID Report 0x53](https://img.shields.io/badge/Taptic_Engine-HID_Report_0x53-ff8c00?style=for-the-badge)](#2-mechpad-mechanical-keyboard-haptics-hid-report-0x53)
[![License: GPL-3.0](https://img.shields.io/badge/License-GPL--3.0--or--later-blue?style=for-the-badge)](LICENSE)

🌐 **Language / Язык:** **English** | **[Русский](README.ru.md)**

<p align="center">
  <b>Single-threaded <code>poll()</code> OLED daemon with zero GTK bloat + 7 Force Touch switch acoustic profiles + native GTK4 control center</b><br>
  Engineered specifically for Apple T2 MacBook Pro / Air running Wayland with <b>Niri + Noctalia Shell</b> on Arch Linux.
</p>

</div>

---

## Features at a Glance:

- **OLED Idle HUD:** clock, Niri workspaces &amp; open window tabs, 3-second cycling CPU/RAM/°C, Battery/Watts, Volume/Brightness, MPRIS scrubbable media capsule, and Pixel Shift.
- **One-Tap Layout &amp; Context Actions:** single-tap `RU`/`EN` keyboard layout toggle, auto-clearing Copy Selected icon, and an on-demand Clipboard button in text inputs and terminals.
- **MechPad (`HID Report 0x53`):** 7 Force Touch mechanical switch acoustic profiles with stabilizer physics, mute/quiet-hours gating, and automatic sleep recovery.
- **Online Predictive Typing (`RU`/`EN`):** zero offline dictionaries, typo-tolerant word &amp; post-space next-word predictions, and common-prefix diff replacement that never erases preceding words.
- **Clipboard Panel &amp; Creative Strips:** 4 latest clipboard items stretched edge-to-edge up to `[Copy]`/`Palette`/`Emoji` with `Ctrl+V` in GUI apps and `Ctrl+Shift+V` in terminals, plus Emoji Strip &amp; HSV Color Picker.
- **Highlighted Word Lookup:** automatic online translation &amp; definition marquee (`RU`/`EN` by system locale) with one-tap copy.
- **Adaptive Layers &amp; Release-Commit Swipes:** Media, `F1–F12`, and Custom 3rd Layer with learned timeouts plus flicker-free 2/3-finger brightness/volume swipes via Noctalia OSD (`wpctl`/`brightnessctl` fallback).
- **Built-In Icon Studio &amp; GTK4 Settings:** live OLED Touch Bar preview, SVG generator from text/PNG/Material/Lucide with automatic theme tinting, live hot-reload, switch tester, and `RU`/`EN` UI.
- **Touch ID &amp; Greeter Support:** localized Touch ID prompts on the Touch Bar and `t2-touchbar-ultra-greeter` for `greetd` login screens.

---

## Architecture Overview

**T2 Touchbar Ultra** separates low-level hardware rendering from graphical configuration into lightweight, purpose-built binaries:

| Component | Role | Technical Highlights |
| :--- | :--- | :--- |
| **`t2-touchbar-ultra`** | Headless DRM/KMS + `libinput` + `uinput` + `hidraw` + D-Bus daemon | **Zero GTK dependencies**, pure `poll()` event loop, hardware commits on swipe release |
| **`t2-touchbar-ultra-settings`** | Native **GTK4 + Libadwaita** Settings Studio | 6 tabs, integrated **Icon Studio** with live OLED preview, live switch tester, `RU / EN` toggle, Reset to Defaults, Save &amp; Restart (`Ctrl+S`) |
| **`t2-touchbar-ultra-greeter`** | Login-screen Touch Bar wrapper | Brings Function/Media keys to `greetd` sessions before user login |
| **`MechPad` (`HID Report 0x53`)** | Trackpad Force Touch acoustic engine | 7 synthesized switch curves, stabilizer physics, `PrepareForSleep` auto-rebind, mute &amp; quiet hours |
| **Smart Input &amp; Selection** | Online predictions, Copy Selected, Word Lookup &amp; Clipboard | Zero offline dictionaries, strict Wayland IME input gating, primary-selection Copy icon, on-demand 4-entry clipboard panel with terminal paste |

> [!NOTE]
> **Built for Niri + Noctalia Shell:**
> - **Niri** powers real-time workspace pills, open window tabs, window focusing, and single-tap keyboard layout cycling (`niri msg --json event-stream`, `niri msg action switch-layout next`).
> - **Noctalia Shell** powers Touch Bar volume/brightness control (`noctalia msg volume-up/down`, `brightness-up/down`), coalesced native brightness OSD popups (`noctalia msg osd-show` / `brightness-osd`), and quick 3rd-layer commands (`screenshot-region`, launcher panels). When Noctalia is absent, volume and brightness seamlessly fall back to `wpctl` and `brightnessctl`.

---

## Technical Feature Breakdown

### 1. Idle Telemetry HUD & OLED Longevity
When action buttons are hidden, the Touch Bar renders an OLED status bar using cached static surfaces and minimal redraws:
- **Locale-Aware UI:** Checks `LC_ALL`, `LC_MESSAGES`, and `LANG`. Displays Russian UI/dates/prompts when starting with `ru`, and switches clock/weekday/date formatting, Touch ID prompts, window switcher labels, word lookup target language, and Settings UI defaults to **English** on all other locales.
- **Niri Workspaces &amp; Window Tabs:** Subscribes to `niri msg --json event-stream` for live workspace pills and clickable open window tabs with custom SVG icons and marquee scrolling.
- **Automatic 3-Second Cycling Widgets:**
  - **System Monitor:** Cycles CPU %, RAM %, and CPU temperature (°C).
  - **Power &amp; Battery:** Cycles Battery % and live power draw in Watts (W) both on battery and AC power.
  - **Audio &amp; Display:** Cycles system Volume / Mute badge and Screen Brightness %.
- **Interactive Keyboard Layout Widget (`RU` / `EN`):** Single tap cycles layouts via `niri msg action switch-layout next`. Ignores swipes/drags (`>= 18 px`), multi-finger gestures, long holds, and blind wake-from-sleep touches.
- **Context Quick Action Slot (Copy Selected / Clipboard Button):** Bare icon slot positioned to the left of the Keyboard Layout widget with uniform `33 px` spacing. Shows the Copy Selected icon while text is highlighted (auto-clearing after copying, clicking elsewhere, pressing editing/deselection keys, or switching windows/workspaces), or the Clipboard button when focused inside a real Wayland text input or terminal and clipboard history is non-empty.
- **MPRIS Media Capsule:** Live progress bar with 1-finger needle scrubbing and animated `"Artist – Title"` track popups with Prev/Next controls.
- **OLED Pixel Shift:** Periodically shifts dashboard elements to prevent burn-in.

### 2. MechPad Mechanical Keyboard Haptics (`HID Report 0x53`)
Synthesizes physical mechanical keystrokes directly on the Apple T2 Force Touch trackpad actuator:

| Profile ID | Switch Name | Category | Acoustic Profile |
| :--- | :--- | :--- | :--- |
| `topre-45g` *(default)* | **Topre 45g** | Electrostatic | Deep, muted HHKB rubber-dome low-frequency thock |
| `cherry-mx-blue` | **Cherry MX Blue** | Clicky | Bright click-jacket snap + sharp 2-stage clack (`5.0 ms` secondary burst) |
| `cherry-mx-brown` | **Cherry MX Brown** | Tactile | Crisp mid-range tactile notch with dry, balanced bottom-out |
| `cherry-mx-red` | **Cherry MX Red** | Linear | Light, smooth linear travel with soft low-mid bottom-out |
| `holy-panda` | **Holy Panda** | Tactile · Thock | Pronounced rounded bump with hollow woody pop |
| `ibm-model-m` | **IBM Model M** | Buckling Spring | Loud sharp snap + metallic spring resonance (`6.5 ms` Stage-2) |
| `gateron-oil-king` | **Gateron Oil King** | Linear · Lubed | Velvety, low-pitched, creamy factory-lubed linear response |

- **Safe Waveform Synthesis:** Combines Gaussian impulse envelopes with up to 3 layered sine waves (`95 Hz – 4.0 kHz`), clamped to Apple's `AmplitudeMax = 70` limit with `sysfs` fallback.
- **Stabilizer Acoustics:** `Space`, `Enter`, `Backspace`, `Delete`, and modifiers automatically use deeper pitch, heavier decay, and custom gain multipliers.
- **Sleep Auto-Rebind &amp; Gating:** Listens to `org.freedesktop.login1.Manager.PrepareForSleep` via D-Bus to re-open `/dev/hidraw*` automatically after resume; silences haptics when system audio is muted or during Quiet Hours (`23:00–10:00` by default).

### 3. Smart Typing, Copy Selected, Word Lookup &amp; Clipboard History
- **Online-Only Predictive Typing (`RU / EN`):** Streams live word &amp; next-word suggestions without bundled offline dictionaries (removing ~130,000 lines of static dictionary bloat), featuring typo tolerance, yellow prefix highlights, and safe replacement:
  - Uses common-prefix diffing (`0` backspaces on normal completions, minimal tail edits on typos) so preceding words are never overwritten;
  - Tracks Wayland `zwp_input_method_manager_v2` `surrounding_text` cursor &amp; `anchor` selection bounds, hiding suggestions while text is selected;
  - Filters out stale chips and self-repeating duplicates after pressing `Space`, with language-script &amp; word-boundary validation for next-word predictions.
- **Wayland Primary-Selection Copy Button:** Event-driven `wl-paste --primary --watch` tracker (up to 64 KB) renders an icon-only Copy button across three contexts:
  1. **Idle Status Bar:** to the left of the Keyboard Layout widget;
  2. **Suggestions / Clipboard Bar:** on the right alongside Palette and Emoji buttons;
  3. **Word Definition Bar:** on the right (copies without dismissing the lookup toast).
  Text is written safely via `wl-copy` stdin, and `current_selection` clears immediately after copying, left-clicking to deselect, pressing non-shift navigation/editing keys, or changing windows/workspaces.
- **Online Word Lookup Marquee:** After a `3000 ms` stabilization delay, fetches word translation &amp; definition via `curl` and scrolls it for `60 s` (targets Russian on `ru*` locales and English otherwise).
- **On-Demand Clipboard Panel &amp; Creative Strips:** Event-driven `wl-paste --watch` history globally capped at the **4 latest entries**. Opens manually via the Clipboard button (shown only in active Wayland text inputs or terminals, hiding reliably on `Deactivated`), stretches `1..=4` paste buttons from the left edge (`KEY_GAP`, no left `✕` button) right up to the `[Copy]`/`Palette`/`Emoji` tool buttons, and pastes via `Ctrl+V` in GUI apps or `Ctrl+Shift+V` in terminals (`wtype`). Also includes a scrollable Emoji Strip and HSV Color Picker (`builtin:colorpicker`).

### 4. Adaptive Layers, Release-Commit Swipes &amp; Touch ID
- **Three Switchable Rows:** Media keys, Function keys (`F1..F12` via `Fn` hold or two-finger horizontal swipe), and Custom 3rd Layer (`Print`/`Ins`/`Del`/`Home`/`End`/`PgUp`/`PgDn` + custom `keys.toml` bindings).
- **Adaptive Timeout Learning:** Dynamically tunes layer visibility (`5 s – 30 s`) based on user continuation behavior.
- **Smooth Release-Commit 2/3-Finger Swipes (`50 px/step`):** Drag 2 or 3 fingers on the Touch Bar to adjust **Brightness** or **Volume** smoothly with live visual feedback and **commit changes to hardware only when fingers release** (eliminating display backlight flicker and audio step stutter). Committed adjustments invoke `noctalia msg` with native Noctalia OSD popups (falling back automatically to `wpctl` / `brightnessctl`). Adaptive haptics click every `1%` during slow gestures, throttle to `5%` ticks on fast swipes, and provide firm `0%`/`100%` stop detents.
- **Touch ID &amp; Greeter Integration:** Localized Touch ID prompt (`Changed` D-Bus signal integration) plus `t2-touchbar-ultra-greeter` for `greetd`.

### 5. T2 Touchbar Ultra Settings Studio (`GTK4 + Libadwaita`) &amp; Icon Studio
Visual control center (`t2-touchbar-ultra-settings`) organized into **6 tabs**:
- *General &amp; Service*, *Gestures*, *Haptics &amp; MechPad*, *Smart Features &amp; Typography*, *Theme Color Editor*, and *Custom Layer Keys (Icon Studio)*.
- **Integrated Icon Studio:** Renders a live OLED preview of the 3rd layer right inside Tab 6, lets you create or import SVG icons from custom text, PNG renders, Material Symbols, or Lucide icons with automatic monochrome white SVG theme tinting, and hot-reloads changes to `keys.toml` and `icons/`.
- Includes a live **Test Switch** button for auditioning all 7 MechPad profiles, instant **`RU / EN`** header toggle, **Reset to Defaults** button, and **Save &amp; Restart (`Ctrl+S`)**.

---

## Configuration

User files live in `$XDG_CONFIG_HOME/t2-touchbar-ultra/` (system defaults in `/etc/t2-touchbar-ultra/`):
- `config.toml` — daemon, haptic, gesture, and smart-feature settings
- `theme.toml` — HEX colors with **hot-reload** (applies without restarting)
- `keys.toml` — custom 3rd-layer buttons (`label = "command"` or `[[key]]` blocks with `icon` / `send` / `run`)
- `icons/` — custom `.svg` icons

Learned layer timeouts (`state.toml`) and clipboard history (`clipboard_history.json`) are stored in `$XDG_STATE_HOME/t2-touchbar-ultra/`.

<details>
<summary><b>Default config.toml &amp; Environment Overrides</b></summary>

```toml
minimum_timeout_ms = 5000
maximum_timeout_ms = 30000
active_brightness = 128
idle_status_bar = true
pixel_shift = true
physical_escape = true

haptic_feedback = true
haptic_mute_with_audio = true
haptic_quiet_hours = true
haptic_quiet_start = "23:00"
haptic_quiet_end = "10:00"
haptic_keyboard = true
haptic_keyboard_profile = "topre-45g"
haptic_keyboard_intensity = 0.15
haptic_keyboard_acoustics = true

two_finger_window_ms = 100
idle_gesture_window_ms = 2000
volume_swipe_step_px = 50
brightness_swipe_step_px = 50
mode_swipe_px = 1000

predictive_typing = true
clipboard_history = true
clipboard_timeout_sec = 10
word_lookup = true
word_lookup_delay_ms = 3000
word_lookup_timeout_sec = 60
```

Environment overrides: `T2_TOUCHBAR_ULTRA_CONFIG`, `T2_TOUCHBAR_ULTRA_THEME`, `T2_TOUCHBAR_ULTRA_KEYS`, `T2_TOUCHBAR_ULTRA_STATE`, `T2_TOUCHBAR_ULTRA_ICONS`.

</details>

---

## Required Packages &amp; Installation

### 1. Apple T2 Kernel Modules (Required on Hardware)
Ensure your Linux T2 kernel / DKMS modules are installed and loaded:
- `t2bdrm-dkms` (or mainline/t2 `appletbdrm`) — Touch Bar DRM/KMS display output
- `t2touchbar-dkms` (or `appletb-kbd` / `appletb-bl`) — Touch Bar touch digitizer &amp; backlight
- `t2_trackpad_actuator-dkms` — Force Touch trackpad actuator (`/dev/hidraw*` + `sysfs`, required for haptics &amp; MechPad)

### 2. Runtime Dependencies (Arch Linux)

| Package | Role |
| :--- | :--- |
| `libinput` | Multi-touch Touch Bar digitizer &amp; host keyboard/trackpad event monitoring |
| `freetype2`, `fontconfig` | High-DPI glyph rasterization, emoji rendering &amp; system font resolution |
| `niri` | Wayland compositor IPC (`event-stream`, workspace/window tabs, window focusing &amp; layout cycling) |
| `noctalia-shell` *(AUR)* | **Noctalia Shell** (`noctalia` CLI) for Touch Bar volume/brightness adjustments, native OSD popups &amp; quick 3rd-layer shortcuts *(falls back automatically to `wpctl` / `brightnessctl` if omitted)* |
| `wl-clipboard` | Primary-selection tracking (`wl-paste`), clipboard history &amp; Copy button (`wl-copy`) |
| `wtype` | Wayland text injection for suggestions, emoji strip &amp; clipboard pasting |
| `curl` | Online predictive typing &amp; highlighted word lookup queries |
| `wireplumber` *(or `libpulse`)* | Volume / mute telemetry and fallback control via `wpctl` (`pactl` fallback if using PulseAudio) |
| `brightnessctl` | Display backlight brightness telemetry &amp; fallback control |
| `gtk4`, `libadwaita` | Required only for the `t2-touchbar-ultra-settings` GUI application |

Install all official repo runtime packages on Arch Linux:
```bash
sudo pacman -S --needed libinput freetype2 fontconfig niri wl-clipboard wtype curl wireplumber brightnessctl gtk4 libadwaita
```

Install **Noctalia Shell** from the AUR (recommended for full volume/brightness &amp; OSD integration):
```bash
yay -S --needed noctalia-shell
# or: paru -S --needed noctalia-shell
```

### 3. Build Dependencies (Building from Source)

| Package | Role |
| :--- | :--- |
| `rust` | Cargo &amp; Rust compiler (Edition 2024 workspace) |
| `pkgconf` | `pkg-config` metadata resolution for `libinput`, `freetype2`, `gtk4`, `libadwaita` |
| `base-devel` | C linker, `make`, and `makepkg` toolchain |

```bash
sudo pacman -S --needed rust pkgconf base-devel
```

### 4. Optional Recommended Packages
- `noto-fonts-emoji` — crisp color emoji rendering in suggestions, media titles &amp; emoji strip
- `cantarell-fonts`, `inter-font` — recommended sans-serif fonts for Touch Bar &amp; Settings UI
- `greetd` — if using `t2-touchbar-ultra-greeter` on the login screen

```bash
sudo pacman -S --needed noto-fonts-emoji cantarell-fonts inter-font
```

### 5. Build from Source &amp; Enable Services
```bash
git clone https://github.com/vlad-sumkin/t2-touchbar-ultra.git
cd t2-touchbar-ultra
RUSTFLAGS="-C target-cpu=native" cargo build --release --workspace
cargo test --workspace
sudo make install
```

Enable systemd services &amp; hardware permissions:
```bash
sudo systemd-sysusers
sudo systemd-tmpfiles --create
sudo usermod -aG t2-touchbar-ultra "$USER"
sudo udevadm control --reload && sudo udevadm trigger --action=change
sudo systemctl enable --now t2-touchbar-ultra-attach.service
sudo systemctl --global enable t2-touchbar-ultra.service
systemctl --user daemon-reload && systemctl --user enable --now t2-touchbar-ultra.service
```

> [!IMPORTANT]
> Reboot once after first adding your user to `t2-touchbar-ultra` so `user@UID.service` receives device permissions for DRM, input, backlight, `uinput`, and `/dev/hidraw*`.

Launch Settings Studio anytime:
```bash
t2-touchbar-ultra-settings
```

---

## License &amp; Notices

Licensed under **GNU General Public License v3.0 or later** ([LICENSE](LICENSE)).  
See [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md) for third-party credits and notices.
