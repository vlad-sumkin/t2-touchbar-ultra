<div align="center">

<img src="assets/icons/hicolor/scalable/apps/org.t2touchbarultra.gtk.svg" width="116" height="116" alt="T2 Touchbar Ultra" />

# ✨ T2 Touchbar Ultra
### Событийный OLED-демон Touch Bar, симулятор механических свитчей через Force Touch и центр настроек для MacBook Apple T2 на Niri + Noctalia Shell

[![Rust](https://img.shields.io/badge/Rust-2024_Edition-orange?style=for-the-badge&logo=rust)](https://www.rust-lang.org/)
[![GTK4 + Libadwaita](https://img.shields.io/badge/Настройки_UI-GTK4_%2B_Libadwaita-3584e4?style=for-the-badge&logo=gnome)](https://gtk.org/)
[![Niri + Noctalia](https://img.shields.io/badge/Среда-Niri_%2B_Noctalia-22c55e?style=for-the-badge)](#)
[![HID Report 0x53](https://img.shields.io/badge/Taptic_Engine-HID_Report_0x53-ff8c00?style=for-the-badge)](#2-mechpad-механические-щелчки-клавиатуры-hid-report-0x53)
[![Лицензия: GPL-3.0](https://img.shields.io/badge/Лицензия-GPL--3.0--or--later-blue?style=for-the-badge)](LICENSE)

🌐 **Язык / Language:** **[English](README.md)** | **Русский**

<p align="center">
  <b>Однопоточный событийный <code>poll()</code>-демон без GTK + 7 акустических профилей Force Touch + интерфейс на GTK4/Libadwaita</b><br>
  Разработано для MacBook Pro / Air на чипе Apple T2 под управлением Wayland со связкой <b>Niri + Noctalia Shell</b> (Arch Linux).
</p>

</div>

---

## Архитектура

**T2 Touchbar Ultra** разделяет низкоуровневый вывод на экран Touch Bar и графическую настройку на отдельные компактные бинарные модули:

| Компонент | Назначение | Технические особенности |
| :--- | :--- | :--- |
| **`t2-touchbar-ultra`** | Фоновый демон DRM/KMS + `libinput` + `uinput` + `hidraw` + D-Bus | **Без GTK-зависимостей**, событийный цикл `poll()`, применение яркости/громкости при отпускании свайпа |
| **`t2-touchbar-ultra-settings`** | Графический конфигуратор **GTK4 + Libadwaita** | 6 вкладок, тестер свитчей, переключатель `RU / EN`, сброс до стандартных, «Сохранить» (`Ctrl+S`) |
| **`t2-touchbar-ultra-greeter`** | Обёртка для экрана входа `greetd` | Обеспечивает работу функциональных и медиа-клавиш до авторизации |
| **`MechPad` (`HID Report 0x53`)** | Акустический синтез через привод Force Touch | 7 профилей свитчей, физика стабилизаторов, восстановление после сна, защита по Mute и тихим часам |
| **Умный ввод и выделение** | Онлайн-подсказки, копирование выделенного, словарь и буфер | Без оффлайн-словарей, отслеживание primary-выделения Wayland до 64 КБ, автоскрытие кнопки копирования |

> [!NOTE]
> **Создано специально под связку Niri + Noctalia Shell:**
> - **Niri** отвечает за индикаторы воркспейсов в реальном времени, вкладки открытых окон, фокус окон и переключение раскладки одиночным касанием (`niri msg --json event-stream`, `niri msg action switch-layout next`).
> - **Noctalia Shell** отвечает за управление громкостью и яркостью с тачбара (`noctalia msg volume-up/down`, `brightness-up/down`), объединяемые нативные OSD-уведомления яркости (`noctalia msg osd-show` / `brightness-osd`) и быстрые команды 3-го слоя (`screenshot-region`, панели лаунчера). Без Noctalia громкость и яркость автоматически переключаются на `wpctl` и `brightnessctl`.

---

## Подробный обзор возможностей

### 1. Инфо-панель ожидания и защита OLED
Вне активных рядов клавиш панель работает как OLED-статус-бар с кэшированием статической подложки:
- **Автоопределение языка интерфейса:** считывает `LC_ALL`, `LC_MESSAGES` и `LANG`. Использует русский язык при локали `ru*` и автоматически переключает часы (день недели и дату), подсказки Touch ID, подписи переключателя окон, язык перевода и язык по умолчанию в настройках на **английский** во всех остальных локалях.
- **Воркспейсы и окна Niri:** получает события из `niri msg --json event-stream`, рисует индикаторы воркспейсов и кликабельные вкладки открытых окон с SVG-иконками и бегущей строкой.
- **Автоматические циклические виджеты (каждые 3 секунды):**
  - **Системный монитор:** CPU %, RAM %, температура CPU (°C).
  - **Питание и батарея:** заряд батареи (%) и текущее энергопотребление в Ваттах (W) как от батареи, так и от сети.
  - **Звук и экран:** текущая громкость / статус Mute и яркость дисплея (%).
- **Интерактивный виджет раскладки (`RU` / `EN`):** одиночное касание циклически переключает раскладку через `niri msg action switch-layout next`; сдвиги (`>= 18 px`), мультитач, длинные нажатия и касания вслепую по спящему экрану игнорируются.
- **Значок копирования выделенного:** минималистичная иконка слева от виджета раскладки с ровным отступом (`33 px`). Показывается только при наличии выделения и автоматически скрывается после копирования, клика мышью, нажатия клавиш редактирования/снятия выделения или смены окна/воркспейса.
- **Медиа-капсула `MPRIS`:** шкала прогресса с перемоткой пальцем и всплывающее уведомление о смене трека с кнопками Prev/Next.
- **Защита от выгорания (`Pixel Shift`):** периодическое незаметное смещение элементов на OLED-матрице.

### 2. MechPad: механические щелчки клавиатуры (`HID Report 0x53`)
Физический привод Force Touch под трекпадом воспроизводит отклик нажатия механических клавиш:

| ID профиля | Название свитча | Тип | Характер звучания и отклика |
| :--- | :--- | :--- | :--- |
| `topre-45g` *(по умолч.)* | **Topre 45g** | Электростатический | Глубокий, приглушённый низкочастотный купольный HHKB-thock |
| `cherry-mx-blue` | **Cherry MX Blue** | Кликающий | Яркий щелчок click-jacket + резкий двухфазный клак (`5.0 ms`) |
| `cherry-mx-brown` | **Cherry MX Brown** | Тактильный | Сухой чёткий тактильный порог со сбалансированным bottom-out |
| `cherry-mx-red` | **Cherry MX Red** | Линейный | Лёгкий плавный линейный ход с мягким нижним ударом |
| `holy-panda` | **Holy Panda** | Тактильный · Thock | Выраженный округлый бугор с полым деревянным отзвуком |
| `ibm-model-m` | **IBM Model M** | Прогибающаяся пружина | Громкий звонкий щелчок + металлический резонанс (`6.5 ms`) |
| `gateron-oil-king` | **Gateron Oil King** | Линейный · Lubed | Мягкий кремовый низкий смазанный линейный отклик |

- **Безопасный синтез волн:** объединяет гауссову огибающую и до 3 синусоидальных несущих (`95 Гц – 4.0 кГц`), жёстко ограниченных пределом `AmplitudeMax = 70` (с автоматическим резервом через `sysfs`).
- **Акустика стабилизаторов:** клавиши `Space`, `Enter`, `Backspace`, `Delete` и модификаторы автоматически звучат глубже и плотнее обычных букв.
- **Автовосстановление и тишина:** слушает сигнал `PrepareForSleep` через `systemd-logind` для автоматического переподключения `/dev/hidraw*` после сна; отключается при системном Mute и в тихие часы (`23:00–10:00` по умолчанию).

### 3. Умный ввод, копирование выделенного, словарь и буфер обмена
- **Онлайн предиктивный ввод (`RU / EN`):** подсказки текущего и следующего слова без локальных словарей (удалены статические базы ~130 000 строк), с исправлением опечаток и жёлтой подсветкой совпадений.
- **Кнопка копирования выделенного текста:** отслеживает primary-выделение Wayland (`wl-paste --primary --watch`, до 64 КБ) и отображает значок копирования без текста в трёх местах:
  1. **На инфо-панели ожидания** — перед виджетом раскладки клавиатуры;
  2. **На панели подсказок слов** — справа рядом с палитрой и эмодзи;
  3. **На панели толкования выделенного слова** — справа (копирует, не закрывая карточку).
  Записывает текст через `stdin` `wl-copy` и сразу скрывает значок после копирования, клика левой кнопкой мыши, навигации/ввода или смены окна/воркспейса.
- **Онлайн-перевод и толкование выделенного слова:** после паузы стабилизации (`3000 ms`) запрашивает перевод и определение через `curl` и прокручивает бегущую строку `60 s` (на русском в `ru*`-локали и на английском в остальных).
- **История буфера обмена и дополнительные панели:** событийное отслеживание (`wl-paste --watch`, автоскрытие `10 s` при фокусе на пустом поле), лента эмодзи и HSV-палитра (`builtin:colorpicker`).

### 4. Адаптивные слои, плавные свайпы и Touch ID
- **Три слоя кнопок:** Медиа, ряд `F1..F12` (удержание `Fn` или свайп) и 3-й пользовательский слой (`Print`/`Ins`/`Del`/`Home`/`End`/`PgUp`/`PgDn` + команды из `keys.toml`).
- **Адаптивные таймеры:** подстраивают длительность показа слоёв (`5 – 30 с`) под ваш ритм работы.
- **Свайпы по отпусканию пальцев (`50 px/шаг`):** при движении 2 или 3 пальцев по тачбару интерфейс плавно предпросматривает уровень яркости или громкости, а фактическое изменение в системе применяется **после отпускания пальцев** — без мерцания экрана и заикания звука. Итоговое изменение отправляется через `noctalia msg` с нативными OSD-попапами Noctalia (с автоматическим откатом на `wpctl` / `brightnessctl`). Адаптивный отклик срабатывает на каждый `1%` при плавном жесте, сокращается до `5%` при быстром свайпе и даёт упор на `0%`/`100%`.
- **Touch ID и экран входа (`greetd`):** локализованное приглашение Touch ID (сигнал D-Bus `Changed`) и обёртка `t2-touchbar-ultra-greeter`.

### 5. Графический центр настроек (`GTK4 + Libadwaita`)
Приложение `t2-touchbar-ultra-settings` разделено на **6 вкладок**:
- *Общие*, *Жесты*, *Отклик (MechPad + Mute)*, *Умные функции и Шрифты*, *Редактор темы*, *Пользовательские кнопки 3-го слоя*.
- Доступны **тестер свитчей** в реальном времени, кнопка **`RU / EN`** в шапке окна, **Сброс до стандартных** и **Сохранить и перезапустить (`Ctrl+S`)**.

---

## Конфигурация

Пользовательские файлы лежат в `$XDG_CONFIG_HOME/t2-touchbar-ultra/` (системные значения по умолчанию — в `/etc/t2-touchbar-ultra/`):
- `config.toml` — настройки демона, жестов, отклика и умных функций
- `theme.toml` — HEX-цвета с **мгновенным применением на лету (hot-reload)**
- `keys.toml` — кнопки 3-го слоя (`метка = "команда"` или секции `[[key]]` с `icon` / `send` / `run`)
- `icons/` — пользовательские `.svg` иконки

Обученные таймеры (`state.toml`) и история буфера (`clipboard_history.json`) хранятся в `$XDG_STATE_HOME/t2-touchbar-ultra/`.

<details>
<summary><b>Стандартный config.toml и переменные окружения</b></summary>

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

Переменные переопределения: `T2_TOUCHBAR_ULTRA_CONFIG`, `T2_TOUCHBAR_ULTRA_THEME`, `T2_TOUCHBAR_ULTRA_KEYS`, `T2_TOUCHBAR_ULTRA_STATE`, `T2_TOUCHBAR_ULTRA_ICONS`.

</details>

---

## Требуемые пакеты и установка

### 1. Модули ядра Apple T2 (обязательны на оборудовании)
Для работы дисплея, сенсора и тактильного мотора должны быть загружены драйверы T2 Linux:
- `t2bdrm-dkms` (или ядерный модуль `appletbdrm`) — вывод изображения DRM/KMS на Touch Bar
- `t2touchbar-dkms` (или `appletb-kbd` / `appletb-bl`) — сенсорный ввод и управление подсветкой Touch Bar
- `t2_trackpad_actuator-dkms` — привод Force Touch трекпада (`/dev/hidraw*` и `sysfs`, нужен для виброотклика и MechPad)

### 2. Пакеты для работы (Runtime, Arch Linux)

| Пакет | Назначение |
| :--- | :--- |
| `libinput` | Чтение мультитача Touch Bar и отслеживание активности клавиатуры/трекпада |
| `freetype2`, `fontconfig` | Отрисовка шрифтов высокой чёткости, эмодзи и подбор системного шрифта |
| `niri` | Событийный IPC композитора (воркспейсы, окна, переключение фокуса и раскладки) |
| `noctalia-shell` *(AUR)* | **Noctalia Shell** (`noctalia` CLI) — управление громкостью/яркостью, нативные OSD-уведомления и команды 3-го слоя *(при отсутствии автоматически заменяется на `wpctl` / `brightnessctl`)* |
| `wl-clipboard` | Отслеживание выделения (`wl-paste`), буфер обмена и кнопка копирования (`wl-copy`) |
| `wtype` | Ввод текста на Wayland при выборе подсказок, эмодзи и фрагментов буфера |
| `curl` | Онлайн-подсказки слов и получение перевода/толкования выделенных слов |
| `wireplumber` *(или `libpulse`)* | Чтение громкости/Mute и резервное управление через `wpctl` (`pactl` для PulseAudio) |
| `brightnessctl` | Получение и резервное изменение яркости дисплея |
| `gtk4`, `libadwaita` | Необходимы для работы графического окна настроек `t2-touchbar-ultra-settings` |

Команда установки runtime-пакетов из официальных репозиториев Arch Linux:
```bash
sudo pacman -S --needed libinput freetype2 fontconfig niri wl-clipboard wtype curl wireplumber brightnessctl gtk4 libadwaita
```

Установка **Noctalia Shell** из AUR (рекомендуется для полноценного OSD и управления с тачбара):
```bash
yay -S --needed noctalia-shell
# или: paru -S --needed noctalia-shell
```

### 3. Зависимости для сборки из исходников

| Пакет | Назначение |
| :--- | :--- |
| `rust` | Компилятор `rustc` и `cargo` (Rust Edition 2024) |
| `pkgconf` | Поиск C-библиотек (`libinput`, `freetype2`, `gtk4`, `libadwaita`) |
| `base-devel` | Системный компоновщик, `make` и инструменты `makepkg` |

```bash
sudo pacman -S --needed rust pkgconf base-devel
```

### 4. Рекомендуемые дополнительные пакеты
- `noto-fonts-emoji` — цветные эмодзи в подсказках, заголовках треков и ленте эмодзи
- `cantarell-fonts`, `inter-font` — шрифты для интерфейса панели и окна настроек
- `greetd` — если используется `t2-touchbar-ultra-greeter` на экране входа

```bash
sudo pacman -S --needed noto-fonts-emoji cantarell-fonts inter-font
```

### 5. Сборка из исходников и включение служб
```bash
git clone https://github.com/vlad-sumkin/t2-touchbar-ultra.git
cd t2-touchbar-ultra
RUSTFLAGS="-C target-cpu=native" cargo build --release --workspace
cargo test --workspace
sudo make install
```

Активация прав доступа и служб `systemd`:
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
> После первого добавления пользователя в группу `t2-touchbar-ultra` перезагрузите ноутбук один раз, чтобы `user@UID.service` получил права на DRM, input, backlight, `uinput` и `/dev/hidraw*`.

Запуск графических настроек:
```bash
t2-touchbar-ultra-settings
```

---

## Лицензия и уведомления

Распространяется по лицензии **GNU General Public License v3.0 или выше** ([LICENSE](LICENSE)).  
Сведения о сторонних компонентах приведены в [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
