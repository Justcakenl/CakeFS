//! Display and mouse preferences from the config file that the drawing
//! and mouse code read while running (set at the start and by the
//! Settings screen): units, dates, size colors, disk bars, the wheel
//! step, the double-click time and the sidebar width. None of them can
//! switch off a question, a check or a dry run.

/// How file sizes are written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Units {
    /// 1 KiB = 1024 bytes (as `du -h`, `ls -lh`).
    #[default]
    Binary,
    /// 1 kB = 1000 bytes (as most desktop file managers).
    Decimal,
}

impl Units {
    pub fn name(self) -> &'static str {
        match self {
            Units::Binary => "binary",
            Units::Decimal => "decimal",
        }
    }

    pub fn from_name(s: &str) -> Option<Units> {
        match s {
            "binary" | "kib" | "1024" => Some(Units::Binary),
            "decimal" | "kb" | "1000" | "si" => Some(Units::Decimal),
            _ => None,
        }
    }
}

/// `sidebar = auto|on|off`: the sidebar of Files.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SidebarMode {
    /// Shown on a wide screen (at least [`WIDE`] columns and [`TALL`]
    /// rows), hidden on a narrow one.
    #[default]
    Auto,
    On,
    Off,
}

/// From this many columns a screen is wide (the sidebar shows with
/// `sidebar = auto`, the date column shows).
pub const WIDE: u16 = 80;
/// From this many rows a screen is tall enough for the sidebar (`auto`).
pub const TALL: u16 = 16;

impl SidebarMode {
    pub fn name(self) -> &'static str {
        match self {
            SidebarMode::Auto => "auto",
            SidebarMode::On => "on",
            SidebarMode::Off => "off",
        }
    }
}

/// The view at the start without a folder argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum StartView {
    #[default]
    Files,
    /// The disk list of Storage.
    Storage,
}

impl StartView {
    pub fn name(self) -> &'static str {
        match self {
            StartView::Files => "files",
            StartView::Storage => "storage",
        }
    }

    pub fn from_name(s: &str) -> Option<StartView> {
        match s {
            "files" => Some(StartView::Files),
            "storage" | "disks" => Some(StartView::Storage),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prefs {
    pub units: Units,
    /// Recent times as `5 h ago`, `yesterday` (else always the date).
    pub relative_dates: bool,
    /// Sizes colored by size (else one color).
    pub size_colors: bool,
    /// Disks with a usage bar (else the free space as text).
    pub disk_bars: bool,
    /// Rows per wheel step in Files (1 to 10).
    pub scroll: u8,
    /// Two clicks within this time open a row (200 to 800 ms).
    pub double_click_ms: u16,
    /// Sidebar width in Files (16 to 40 cells; 0: by the screen width).
    pub sidebar_width: u8,
}

impl Default for Prefs {
    fn default() -> Prefs {
        Prefs {
            units: Units::Binary,
            relative_dates: true,
            size_colors: true,
            disk_bars: true,
            scroll: 3,
            double_click_ms: 400,
            sidebar_width: 0,
        }
    }
}

pub const SCROLL: std::ops::RangeInclusive<u8> = 1..=10;
pub const DOUBLE_CLICK: std::ops::RangeInclusive<u16> = 200..=800;
pub const SIDEBAR: std::ops::RangeInclusive<u8> = 16..=40;

#[cfg(not(test))]
static CURRENT: std::sync::RwLock<Option<Prefs>> = std::sync::RwLock::new(None);

#[cfg(test)]
thread_local! {
    static CURRENT_TEST: std::cell::Cell<Option<Prefs>> = const { std::cell::Cell::new(None) };
}

pub fn set_current(p: Prefs) {
    #[cfg(not(test))]
    {
        *CURRENT.write().unwrap_or_else(|e| e.into_inner()) = Some(p);
    }
    #[cfg(test)]
    CURRENT_TEST.with(|c| c.set(Some(p)));
}

/// The preferences in use (the defaults when none were set).
pub fn current() -> Prefs {
    #[cfg(not(test))]
    {
        CURRENT
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .unwrap_or_default()
    }
    #[cfg(test)]
    CURRENT_TEST.with(|c| c.get().unwrap_or_default())
}
