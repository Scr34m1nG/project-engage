//! Datasheet palette, theme preference, and Follow Windows resolution.
//!
//! `WM_PAINT` reads cached atomics only; registry I/O happens at startup and on
//! theme changes.

use crate::flyout::model::ChipTone;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
use winreg::RegKey;
use windows::Win32::Foundation::COLORREF;
use windows::Win32::Graphics::Gdi::{GetSysColor, COLOR_WINDOW, COLOR_WINDOWTEXT};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, WM_APP, SPI_GETHIGHCONTRAST, SPI_SETHIGHCONTRAST,
};

const THEME_KEY_PATH: &str = r"Software\ProjectEngage";
const THEME_VALUE_NAME: &str = "Theme";
const PERSONALIZE_KEY_PATH: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
const APPS_USE_LIGHT_VALUE_NAME: &str = "AppsUseLightTheme";
const IMMERSIVE_COLOR_SET: &str = "ImmersiveColorSet";

pub const WM_APP_THEME: u32 = WM_APP + 50;

const fn rgb(hex: u32) -> COLORREF {
    COLORREF(
        ((hex >> 16) & 0xFF)
            | (hex & 0xFF00)
            | ((hex & 0xFF) << 16),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub paper: COLORREF,
    pub ink: COLORREF,
    pub surface: COLORREF,
    pub muted: COLORREF,
    pub accent: COLORREF,
    pub white: COLORREF,
}

pub const fn light_palette() -> Palette {
    Palette {
        paper: rgb(0xF2F2EF),
        ink: rgb(0x141412),
        surface: rgb(0xDFDFD9),
        muted: rgb(0x5F5F5A),
        accent: rgb(0xC2410C),
        white: rgb(0xFFFFFF),
    }
}

pub const fn dark_palette() -> Palette {
    Palette {
        paper: rgb(0x1F201E),
        ink: rgb(0xDCDAD2),
        surface: rgb(0x30312D),
        muted: rgb(0x969791),
        accent: rgb(0xC2410C),
        white: rgb(0xFFFFFF),
    }
}

pub const fn high_contrast_palette(window: u32, text: u32) -> Palette {
    Palette {
        paper: COLORREF(window),
        ink: COLORREF(text),
        surface: COLORREF(window),
        muted: COLORREF(text),
        accent: COLORREF(text),
        white: COLORREF(window),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemePreference {
    System,
    Light,
    Dark,
}

impl ThemePreference {
    pub const fn as_str(self) -> &'static str {
        match self {
            ThemePreference::System => "system",
            ThemePreference::Light => "light",
            ThemePreference::Dark => "dark",
        }
    }

    pub fn parse(value: &str) -> Self {
        let trimmed = value.trim();
        if trimmed.eq_ignore_ascii_case("light") {
            ThemePreference::Light
        } else if trimmed.eq_ignore_ascii_case("dark") {
            ThemePreference::Dark
        } else {
            ThemePreference::System
        }
    }

    const fn code(self) -> u8 {
        match self {
            ThemePreference::System => 0,
            ThemePreference::Light => 1,
            ThemePreference::Dark => 2,
        }
    }

    const fn from_code(code: u8) -> Self {
        match code {
            1 => ThemePreference::Light,
            2 => ThemePreference::Dark,
            _ => ThemePreference::System,
        }
    }
}

/// `true` selects the dark palette. `AppsUseLightTheme`: `0` = dark, `1` = light,
/// missing (`None`) = light.
pub fn resolve_theme(preference: ThemePreference, apps_use_light: Option<u32>) -> bool {
    match preference {
        ThemePreference::Light => false,
        ThemePreference::Dark => true,
        ThemePreference::System => apps_use_light == Some(0),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChipForm {
    pub fill: COLORREF,
    pub border: COLORREF,
    pub label: COLORREF,
}

pub fn chip_form(tone: ChipTone, p: &Palette) -> ChipForm {
    match tone {
        ChipTone::Protected => ChipForm {
            fill: p.ink,
            border: p.ink,
            label: p.paper,
        },
        ChipTone::Charging => ChipForm {
            fill: p.accent,
            border: p.ink,
            label: p.white,
        },
        ChipTone::OnBattery => ChipForm {
            fill: p.surface,
            border: p.ink,
            label: p.ink,
        },
        ChipTone::OneShot => ChipForm {
            fill: p.paper,
            border: p.accent,
            label: p.ink,
        },
        ChipTone::Offline => ChipForm {
            fill: p.paper,
            border: p.ink,
            label: p.ink,
        },
        ChipTone::Unsupported => ChipForm {
            fill: p.paper,
            border: p.muted,
            label: p.ink,
        },
    }
}

static PREFERENCE: AtomicU8 = AtomicU8::new(0);
static EFFECTIVE_DARK: AtomicBool = AtomicBool::new(false);
static HIGH_CONTRAST: AtomicBool = AtomicBool::new(false);
static HC_PAPER: AtomicU32 = AtomicU32::new(0x00FFFFFF);
static HC_INK: AtomicU32 = AtomicU32::new(0x00000000);

fn read_preference() -> ThemePreference {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    hkcu.open_subkey_with_flags(THEME_KEY_PATH, KEY_READ)
        .ok()
        .and_then(|key| key.get_value::<String, _>(THEME_VALUE_NAME).ok())
        .map(|value| ThemePreference::parse(&value))
        .unwrap_or(ThemePreference::System)
}

fn read_apps_use_light() -> Option<u32> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    hkcu.open_subkey_with_flags(PERSONALIZE_KEY_PATH, KEY_READ)
        .ok()
        .and_then(|key| key.get_value::<u32, _>(APPS_USE_LIGHT_VALUE_NAME).ok())
}

fn write_preference(preference: ThemePreference) -> Result<(), String> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (key, _) = hkcu
        .create_subkey(THEME_KEY_PATH)
        .map_err(|e| format!("failed to create HKCU\\{THEME_KEY_PATH}: {e}"))?;
    key.set_value(THEME_VALUE_NAME, &preference.as_str())
        .map_err(|e| format!("failed to set theme preference: {e}"))
}

pub fn preference() -> ThemePreference {
    ThemePreference::from_code(PREFERENCE.load(Ordering::SeqCst))
}

pub fn is_high_contrast() -> bool {
    HIGH_CONTRAST.load(Ordering::SeqCst)
}

pub fn palette_for(
    high_contrast: bool,
    dark: bool,
    hc_window: u32,
    hc_text: u32,
) -> Palette {
    if high_contrast {
        high_contrast_palette(hc_window, hc_text)
    } else if dark {
        dark_palette()
    } else {
        light_palette()
    }
}

pub fn palette() -> Palette {
    palette_for(
        is_high_contrast(),
        EFFECTIVE_DARK.load(Ordering::SeqCst),
        HC_PAPER.load(Ordering::SeqCst),
        HC_INK.load(Ordering::SeqCst),
    )
}

pub fn init() {
    let preference = read_preference();
    PREFERENCE.store(preference.code(), Ordering::SeqCst);
    unsafe { refresh() };
}

fn update_effective_dark() {
    let preference = preference();
    let apps_use_light = if preference == ThemePreference::System {
        read_apps_use_light()
    } else {
        None
    };
    EFFECTIVE_DARK.store(resolve_theme(preference, apps_use_light), Ordering::SeqCst);
}

pub fn set_preference(preference: ThemePreference) -> Result<(), String> {
    PREFERENCE.store(preference.code(), Ordering::SeqCst);
    update_effective_dark();
    write_preference(preference)
}

pub unsafe fn refresh() {
    let high_contrast = high_contrast_on();
    HIGH_CONTRAST.store(high_contrast, Ordering::SeqCst);
    HC_PAPER.store(GetSysColor(COLOR_WINDOW), Ordering::SeqCst);
    HC_INK.store(GetSysColor(COLOR_WINDOWTEXT), Ordering::SeqCst);
    update_effective_dark();
}

/// Re-checks High Contrast and the system app theme on a relevant
/// `WM_SETTINGCHANGE`; returns whether a theme refresh ran.
pub unsafe fn on_setting_change(wparam: usize, lparam: isize) -> bool {
    let high_contrast_change = wparam == SPI_SETHIGHCONTRAST.0 as usize;
    let theme_change = wide_equals(lparam, IMMERSIVE_COLOR_SET);
    if !high_contrast_change && !theme_change {
        return false;
    }
    refresh();
    true
}

unsafe fn high_contrast_on() -> bool {
    let mut hc = HIGHCONTRASTW::default();
    hc.cbSize = std::mem::size_of::<HIGHCONTRASTW>() as u32;
    let ok = SystemParametersInfoW(
        SPI_GETHIGHCONTRAST,
        hc.cbSize,
        Some(&mut hc as *mut _ as *mut c_void),
        Default::default(),
    );
    ok.is_ok() && (hc.dwFlags.0 & HCF_HIGHCONTRASTON.0) != 0
}

unsafe fn wide_equals(lparam: isize, expected: &str) -> bool {
    if lparam == 0 {
        return false;
    }
    let ptr = lparam as *const u16;
    let mut len = 0usize;
    while len < 256 && *ptr.add(len) != 0 {
        len += 1;
    }
    let slice = std::slice::from_raw_parts(ptr, len);
    String::from_utf16_lossy(slice) == expected
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel(value: f64) -> f64 {
        if value <= 0.03928 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    }

    fn luminance(color: COLORREF) -> f64 {
        let r = (color.0 & 0xFF) as f64 / 255.0;
        let g = ((color.0 >> 8) & 0xFF) as f64 / 255.0;
        let b = ((color.0 >> 16) & 0xFF) as f64 / 255.0;
        0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b)
    }

    fn contrast_ratio(a: COLORREF, b: COLORREF) -> f64 {
        let la = luminance(a);
        let lb = luminance(b);
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    fn assert_aa(p: &Palette, name: &str) {
        let pairs = [
            ("ink on paper", p.ink, p.paper),
            ("paper on ink", p.paper, p.ink),
            ("ink on surface", p.ink, p.surface),
            ("white on accent", p.white, p.accent),
            ("muted on paper", p.muted, p.paper),
        ];
        for (pair, fg, bg) in pairs {
            let ratio = contrast_ratio(fg, bg);
            assert!(
                ratio >= 4.5,
                "{name}: {pair} contrast {ratio:.2} is below 4.5"
            );
        }
        let outline = contrast_ratio(p.accent, p.paper);
        assert!(
            outline >= 3.0,
            "{name}: accent outline contrast {outline:.2} is below 3.0"
        );
    }

    #[test]
    fn tokens_match_the_approved_datasheet_palette() {
        assert_eq!(light_palette().paper, rgb(0xF2F2EF));
        assert_eq!(light_palette().ink, rgb(0x141412));
        assert_eq!(light_palette().surface, rgb(0xDFDFD9));
        assert_eq!(light_palette().muted, rgb(0x5F5F5A));
        assert_eq!(light_palette().accent, rgb(0xC2410C));
        assert_eq!(light_palette().white, rgb(0xFFFFFF));

        assert_eq!(dark_palette().paper, rgb(0x1F201E));
        assert_eq!(dark_palette().ink, rgb(0xDCDAD2));
        assert_eq!(dark_palette().surface, rgb(0x30312D));
        assert_eq!(dark_palette().muted, rgb(0x969791));
        assert_eq!(dark_palette().accent, rgb(0xC2410C));
        assert_eq!(dark_palette().white, rgb(0xFFFFFF));
    }

    #[test]
    fn key_text_pairs_pass_aa_in_light_dark_and_high_contrast() {
        assert_aa(&light_palette(), "light");
        assert_aa(&dark_palette(), "dark");
        let hc = high_contrast_palette(0x00FFFFFF, 0x00000000);
        assert_aa(&hc, "high contrast");
        assert_eq!(hc.paper, hc.surface);
        assert_eq!(hc.ink, hc.muted);
        assert_eq!(hc.ink, hc.accent);
        assert_eq!(hc.white, hc.paper);
        assert!((contrast_ratio(hc.ink, hc.paper) - 21.0).abs() < 0.01);
    }

    #[test]
    fn resolve_theme_maps_preference_and_windows_theme() {
        assert!(!resolve_theme(ThemePreference::Light, Some(0)));
        assert!(!resolve_theme(ThemePreference::Light, Some(1)));
        assert!(!resolve_theme(ThemePreference::Light, None));

        assert!(resolve_theme(ThemePreference::Dark, Some(0)));
        assert!(resolve_theme(ThemePreference::Dark, Some(1)));
        assert!(resolve_theme(ThemePreference::Dark, None));

        assert!(resolve_theme(ThemePreference::System, Some(0)));
        assert!(!resolve_theme(ThemePreference::System, Some(1)));
        assert!(!resolve_theme(ThemePreference::System, None));
    }

    #[test]
    fn preference_parsing_defaults_to_system() {
        assert_eq!(ThemePreference::parse("system"), ThemePreference::System);
        assert_eq!(ThemePreference::parse("light"), ThemePreference::Light);
        assert_eq!(ThemePreference::parse("dark"), ThemePreference::Dark);
        assert_eq!(ThemePreference::parse(" LIGHT "), ThemePreference::Light);
        assert_eq!(ThemePreference::parse("Dark"), ThemePreference::Dark);
        assert_eq!(ThemePreference::parse(""), ThemePreference::System);
        assert_eq!(ThemePreference::parse("sepia"), ThemePreference::System);
        for preference in [
            ThemePreference::System,
            ThemePreference::Light,
            ThemePreference::Dark,
        ] {
            assert_eq!(
                ThemePreference::parse(preference.as_str()),
                preference
            );
        }
    }

    #[test]
    fn palette_selection_prefers_high_contrast_over_theme() {
        let white = 0x00FFFFFF;
        let black = 0x00000000;
        assert_eq!(palette_for(false, false, white, black), light_palette());
        assert_eq!(palette_for(false, true, white, black), dark_palette());
        assert_eq!(
            palette_for(true, false, white, black),
            high_contrast_palette(white, black)
        );
        assert_eq!(
            palette_for(true, true, white, black),
            high_contrast_palette(white, black)
        );
    }

    #[test]
    fn chip_tones_use_form_and_label_not_colour_alone() {
        for p in [light_palette(), dark_palette()] {
            assert_eq!(
                chip_form(ChipTone::Protected, &p),
                ChipForm {
                    fill: p.ink,
                    border: p.ink,
                    label: p.paper
                }
            );
            assert_eq!(
                chip_form(ChipTone::Charging, &p),
                ChipForm {
                    fill: p.accent,
                    border: p.ink,
                    label: p.white
                }
            );
            assert_eq!(
                chip_form(ChipTone::OnBattery, &p),
                ChipForm {
                    fill: p.surface,
                    border: p.ink,
                    label: p.ink
                }
            );
            assert_eq!(
                chip_form(ChipTone::OneShot, &p),
                ChipForm {
                    fill: p.paper,
                    border: p.accent,
                    label: p.ink
                }
            );
            assert_eq!(
                chip_form(ChipTone::Offline, &p),
                ChipForm {
                    fill: p.paper,
                    border: p.ink,
                    label: p.ink
                }
            );
            assert_eq!(
                chip_form(ChipTone::Unsupported, &p),
                ChipForm {
                    fill: p.paper,
                    border: p.muted,
                    label: p.ink
                }
            );
        }
        let hc = high_contrast_palette(0x00FFFFFF, 0x00000000);
        assert_eq!(
            chip_form(ChipTone::Protected, &hc),
            ChipForm {
                fill: hc.ink,
                border: hc.ink,
                label: hc.paper
            }
        );
        assert_eq!(
            chip_form(ChipTone::Charging, &hc),
            ChipForm {
                fill: hc.accent,
                border: hc.ink,
                label: hc.white
            }
        );
        assert_eq!(
            chip_form(ChipTone::OneShot, &hc),
            ChipForm {
                fill: hc.paper,
                border: hc.accent,
                label: hc.ink
            }
        );
    }
}
