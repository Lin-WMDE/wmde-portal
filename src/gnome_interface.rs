// WMDE: the org.gnome.desktop.interface keys of the Settings portal.
//
// GTK4 on Wayland reads these keys only from the portal. Once the portal answers at all, a key
// missing from the answer takes GTK's built-in default rather than settings.ini, and that
// default icon theme ("gnome") is not installed, which leaves GTK4 apps with hicolor alone. The
// values are the ones wmde-settings-daemon writes to gsettings for GTK3 and X11: the icon theme
// and font families of the current theme, the compositor's cursor theme and size, font sizes
// kept from gsettings, and scroll bars always shown, as in libcosmic, rather than GTK's overlay
// ones.

use std::process::Command;

use cosmic_config::ConfigGet;

pub const ICON_THEME_KEY: &str = "icon-theme";
pub const FONT_NAME_KEY: &str = "font-name";
pub const MONOSPACE_FONT_NAME_KEY: &str = "monospace-font-name";
pub const CURSOR_THEME_KEY: &str = "cursor-theme";
pub const CURSOR_SIZE_KEY: &str = "cursor-size";
pub const OVERLAY_SCROLLING_KEY: &str = "overlay-scrolling";

const COMP_CONFIG_ID: &str = "fun.wmde.Comp";
const COMP_CURSOR_THEME_KEY: &str = "cursor_theme";
const COMP_CURSOR_SIZE_KEY: &str = "cursor_size";
/// The cursor theme the compositor falls back to, installed by wmde-themes.
const DEFAULT_CURSOR_THEME: &str = "WMDE-cursors";
const DEFAULT_CURSOR_SIZE: u32 = 24;
/// The stack's interface text size, 12px, is 9pt at 96 DPI.
const DEFAULT_FONT_SIZE: &str = "9";

/// One key's value, typed as in the org.gnome.desktop.interface schema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    Str(String),
    Int(i32),
    Bool(bool),
}

impl Value {
    pub fn owned_variant(&self) -> Option<zbus::OwnedVariant> {
        match self {
            Value::Str(s) => zbus::OwnedVariant::try_from(zbus::Variant::from(s.as_str())).ok(),
            Value::Int(i) => Some(zbus::OwnedVariant::from(*i)),
            Value::Bool(b) => Some(zbus::OwnedVariant::from(*b)),
        }
    }

    pub fn variant(&self) -> zbus::Variant<'_> {
        match self {
            Value::Str(s) => zbus::Variant::from(s.as_str()),
            Value::Int(i) => zbus::Variant::from(*i),
            Value::Bool(b) => zbus::Variant::from(*b),
        }
    }
}

/// The keys that follow the theme.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Look {
    pub icon_theme: String,
    pub font_name: String,
    pub monospace_font_name: String,
}

impl Look {
    /// Runs `gsettings` for the font sizes, so it blocks.
    pub fn new(icon_theme: String, font_family: &str, mono_family: &str) -> Self {
        Self {
            icon_theme,
            font_name: font_name(font_family, FONT_NAME_KEY),
            monospace_font_name: font_name(mono_family, MONOSPACE_FONT_NAME_KEY),
        }
    }

    pub fn from_theme(theme: &cosmic::cosmic_theme::Theme) -> Self {
        Self::new(
            theme.icon_theme.clone(),
            &theme.font.family,
            &theme.mono_font.family,
        )
    }

    pub fn entries(&self) -> [(&'static str, Value); 3] {
        [
            (ICON_THEME_KEY, Value::Str(self.icon_theme.clone())),
            (FONT_NAME_KEY, Value::Str(self.font_name.clone())),
            (
                MONOSPACE_FONT_NAME_KEY,
                Value::Str(self.monospace_font_name.clone()),
            ),
        ]
    }
}

/// The keys that follow the compositor's `cursor_theme` and `cursor_size`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub theme: String,
    pub size: i32,
}

impl Cursor {
    /// The compositor's own fallbacks (`load_cursor_env` in wmde-comp): an unset or empty theme
    /// is `$XCURSOR_THEME`, then WMDE-cursors; an unset or zero size is `$XCURSOR_SIZE`, then 24.
    pub fn read() -> Self {
        let config = cosmic_config::Config::new(COMP_CONFIG_ID, 1).ok();
        let theme = config
            .as_ref()
            .and_then(|config| config.get::<Option<String>>(COMP_CURSOR_THEME_KEY).ok())
            .flatten()
            .filter(|theme| !theme.is_empty())
            .or_else(|| {
                std::env::var("XCURSOR_THEME")
                    .ok()
                    .filter(|theme| !theme.is_empty())
            })
            .unwrap_or_else(|| DEFAULT_CURSOR_THEME.to_owned());
        let size = config
            .as_ref()
            .and_then(|config| config.get::<Option<u32>>(COMP_CURSOR_SIZE_KEY).ok())
            .flatten()
            .filter(|size| *size > 0)
            .or_else(|| {
                std::env::var("XCURSOR_SIZE")
                    .ok()
                    .and_then(|size| size.parse().ok())
            })
            .unwrap_or(DEFAULT_CURSOR_SIZE);
        Self {
            theme,
            size: i32::try_from(size).unwrap_or(DEFAULT_CURSOR_SIZE as i32),
        }
    }

    pub fn entries(&self) -> [(&'static str, Value); 2] {
        [
            (CURSOR_THEME_KEY, Value::Str(self.theme.clone())),
            (CURSOR_SIZE_KEY, Value::Int(self.size)),
        ]
    }

    /// Calls `on_change` with a fresh reading whenever the compositor's cursor keys change.
    /// The watcher stops when the returned value is dropped.
    pub fn watch(
        on_change: impl Fn(Cursor) + Send + Sync + 'static,
    ) -> Result<Box<dyn std::any::Any + Send>, cosmic_config::Error> {
        let config = cosmic_config::Config::new(COMP_CONFIG_ID, 1)?;
        let watcher = config.watch(move |_, keys| {
            if keys
                .iter()
                .any(|key| key == COMP_CURSOR_THEME_KEY || key == COMP_CURSOR_SIZE_KEY)
            {
                on_change(Cursor::read());
            }
        })?;
        Ok(Box::new(watcher))
    }
}

/// `family size`, with the size kept from the current gsettings value, as wmde-settings-daemon
/// writes it: apps such as VTE terminals expect a full Pango font description.
fn font_name(family: &str, key: &str) -> String {
    let current = Command::new("gsettings")
        .args(["get", crate::GNOME_DESKTOP_INTERFACE_NAMESPACE, key])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned());
    let size = current
        .as_deref()
        .and_then(font_description_size)
        .unwrap_or(DEFAULT_FONT_SIZE);
    format!("{family} {size}")
}

/// The size of a Pango font description as `gsettings get` prints it, quoted: `'Noto Sans 11'`.
fn font_description_size(description: &str) -> Option<&str> {
    let description = description.trim().trim_matches(|c| c == '\'' || c == '"');
    let (_, size) = description.rsplit_once(' ')?;
    let number = size.strip_suffix("px").unwrap_or(size);
    let value: f64 = number.parse().ok()?;
    (value.is_finite() && value > 0.0).then_some(size)
}

#[cfg(test)]
mod tests {
    use super::font_description_size;

    #[test]
    fn size_of_quoted_description() {
        assert_eq!(font_description_size("'Noto Sans 11'\n"), Some("11"));
        assert_eq!(font_description_size("'Noto Sans Mono 10.5'"), Some("10.5"));
        assert_eq!(font_description_size("'Noto Sans 12px'"), Some("12px"));
    }

    #[test]
    fn no_size() {
        assert_eq!(font_description_size("'Noto Sans'"), None);
        assert_eq!(font_description_size("'Noto 0'"), None);
        assert_eq!(font_description_size(""), None);
    }
}
