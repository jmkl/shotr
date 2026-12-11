//! `config.toml` next to the exe. It is created with the defaults when missing.
//! Hotkeys are read at startup; recording settings before every recording.
use crate::record::{Format, Settings};
use std::path::PathBuf;

const DEFAULT: &str = r#"# shotr settings.

# Restart shotr after changing hotkeys. Use Ctrl, Alt, Shift, Win and one of:
# PrintScreen, F1-F24, A-Z, 0-9, Space, Insert, Delete, Home, End, PageUp,
# PageDown, Pause, ScrollLock. Letters, digits and Space need Ctrl, Alt or Win.
[hotkeys]
screenshot = "PrintScreen"
record = "Shift+PrintScreen"  # press again to stop and save

# Everything below applies to the next recording.
[record]
format = "mp4"  # used by the record hotkey: "mp4", "webp" or "gif"

[mp4]
fps = 30       # 1 to 60
quality = 70   # 1 to 100. Higher is sharper and larger.

[webp]
fps = 20       # 1 to 60
quality = 100  # 1 to 100. 100 is lossless and often the smallest for plain
               # UI and text. 1 to 99 is lossy: try 75 for video or photos.

[gif]
fps = 10       # 1 to 50
quality = 100  # 1 to 100. Sets the colors per frame: 100 is 256 colors,
               # lower means fewer colors and a smaller file.
"#;

/// Values RegisterHotKey takes, plus the text for messages.
#[derive(Clone, PartialEq, Debug)]
pub struct Hotkey {
    pub mods: u32,
    pub vk: u32,
    pub label: String,
}

#[derive(PartialEq, Debug)]
pub struct Config {
    pub screenshot: Hotkey,
    pub record: Hotkey,
    /// What the record hotkey produces.
    pub format: Format,
    mp4: Settings,
    webp: Settings,
    gif: Settings,
}

impl Default for Config {
    fn default() -> Config {
        let settings = |format, fps, quality| Settings { format, fps, quality };
        let hotkey = |mods, label: &str| Hotkey {
            mods,
            vk: VK_SNAPSHOT,
            label: label.into(),
        };
        Config {
            screenshot: hotkey(0, "PrintScreen"),
            record: hotkey(MOD_SHIFT, "Shift+PrintScreen"),
            format: Format::Mp4,
            mp4: settings(Format::Mp4, 30, 70),
            webp: settings(Format::WebP, 20, 100),
            gif: settings(Format::Gif, 10, 100),
        }
    }
}

impl Config {
    pub fn settings(&self, format: Format) -> Settings {
        match format {
            Format::Mp4 => self.mp4,
            Format::WebP => self.webp,
            Format::Gif => self.gif,
        }
    }
}

// Win32 values, spelled out so this file has no Windows dependency.
const MOD_ALT: u32 = 1;
const MOD_CONTROL: u32 = 2;
const MOD_SHIFT: u32 = 4;
const MOD_WIN: u32 = 8;
const VK_SNAPSHOT: u32 = 0x2C;

/// "Ctrl+Shift+F9" and the like, case-insensitive.
fn parse_hotkey(text: &str) -> Option<Hotkey> {
    let mut mods = 0;
    let mut vk = None;
    for part in text.split('+') {
        let part = part.trim().to_ascii_lowercase();
        let modifier = match part.as_str() {
            "ctrl" | "control" => MOD_CONTROL,
            "alt" => MOD_ALT,
            "shift" => MOD_SHIFT,
            "win" => MOD_WIN,
            _ => 0,
        };
        if modifier != 0 {
            mods |= modifier;
        } else if vk.replace(parse_key(&part)?).is_some() {
            return None; // two non-modifier keys
        }
    }
    let vk = vk?;
    // A bare letter, digit or Space would stop that key from typing anywhere.
    let types = vk == 0x20 || (0x30..=0x5A).contains(&vk);
    if types && mods & (MOD_CONTROL | MOD_ALT | MOD_WIN) == 0 {
        return None;
    }
    Some(Hotkey {
        mods,
        vk,
        label: text.trim().into(),
    })
}

fn parse_key(key: &str) -> Option<u32> {
    if let [c] = key.as_bytes() {
        return c
            .is_ascii_alphanumeric()
            .then(|| c.to_ascii_uppercase() as u32);
    }
    if let Some(n) = key.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
        return (1..=24).contains(&n).then(|| 0x6F + n);
    }
    Some(match key {
        "printscreen" | "prtscn" | "prtsc" | "printscrn" => VK_SNAPSHOT,
        "space" => 0x20,
        "insert" => 0x2D,
        "delete" => 0x2E,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" => 0x21,
        "pagedown" => 0x22,
        "pause" => 0x13,
        "scrolllock" => 0x91,
        _ => return None,
    })
}

fn path() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.with_file_name("config.toml"))
}

/// Writes the default file if there is none. Never overwrites.
pub fn ensure() {
    use std::io::Write;
    let Some(path) = path() else { return };
    if let Ok(mut f) = std::fs::OpenOptions::new().write(true).create_new(true).open(path) {
        let _ = f.write_all(DEFAULT.as_bytes());
    }
}

pub fn load() -> Result<Config, String> {
    ensure();
    let Some(path) = path() else {
        return Ok(Config::default());
    };
    match std::fs::read_to_string(&path) {
        // Notepad may save with a BOM.
        Ok(text) => parse(text.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("{}\n\n{e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(format!("{}\n\n{e}", path.display())),
    }
}

/// Missing sections and keys keep their defaults; typos are errors.
fn parse(text: &str) -> Result<Config, String> {
    let root: toml::Table = text.parse().map_err(|e: toml::de::Error| e.to_string())?;
    let mut out = Config::default();
    for (section, value) in &root {
        let table = value
            .as_table()
            .ok_or_else(|| format!("{section} must be a [section]"))?;
        for (key, value) in table {
            let name = format!("{section}.{key}");
            match (section.as_str(), key.as_str()) {
                ("hotkeys", "screenshot" | "record") => {
                    let hotkey = value
                        .as_str()
                        .and_then(parse_hotkey)
                        .ok_or_else(|| format!("{name} is not a usable hotkey: {value}"))?;
                    if key == "screenshot" {
                        out.screenshot = hotkey;
                    } else {
                        out.record = hotkey;
                    }
                }
                ("record", "format") => {
                    out.format = match value.as_str().map(str::to_ascii_lowercase).as_deref() {
                        Some("mp4") => Format::Mp4,
                        Some("webp") => Format::WebP,
                        Some("gif") => Format::Gif,
                        _ => return Err(format!("{name} must be \"mp4\", \"webp\" or \"gif\"")),
                    };
                }
                ("mp4" | "webp" | "gif", "fps" | "quality") => {
                    let (target, max_fps) = match section.as_str() {
                        "mp4" => (&mut out.mp4, 60),
                        "webp" => (&mut out.webp, 60),
                        _ => (&mut out.gif, 50),
                    };
                    let (slot, max) = if key == "fps" {
                        (&mut target.fps, max_fps)
                    } else {
                        (&mut target.quality, 100)
                    };
                    *slot = value
                        .as_integer()
                        .filter(|n| (1..=max).contains(n))
                        .ok_or_else(|| format!("{name} must be a whole number from 1 to {max}"))?
                        as u32;
                }
                _ => return Err(format!("unknown key: {name}")),
            }
        }
        if !["hotkeys", "record", "mp4", "webp", "gif"].contains(&section.as_str()) {
            return Err(format!("unknown section: {section}"));
        }
    }
    if (out.screenshot.mods, out.screenshot.vk) == (out.record.mods, out.record.vk) {
        return Err("the screenshot and record hotkeys are the same".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_file_matches_defaults() {
        assert_eq!(parse(DEFAULT).unwrap(), Config::default());
        assert_eq!(parse("").unwrap(), Config::default());
    }

    #[test]
    fn overrides() {
        let c = parse(
            "[hotkeys]\nscreenshot = \"ctrl + alt + s\"\nrecord = \"F9\"\n\
             [record]\nformat = \"GIF\"\n[gif]\nfps = 15\n",
        )
        .unwrap();
        assert_eq!((c.screenshot.mods, c.screenshot.vk), (MOD_CONTROL | MOD_ALT, 'S' as u32));
        assert_eq!((c.record.mods, c.record.vk), (0, 0x78));
        assert_eq!(c.format, Format::Gif);
        assert_eq!(c.settings(c.format).fps, 15);
        assert_eq!(c.settings(Format::WebP), Config::default().webp);
    }

    #[test]
    fn rejects_mistakes() {
        for bad in [
            "[gif]\nfps = 51",
            "[webp]\nquality = 0",
            "[webp]\nfsp = 3",
            "[gfi]",
            "gif = 1",
            "[gif",
            "[record]\nformat = \"avi\"",
            "[hotkeys]\nrecord = \"R\"",
            "[hotkeys]\nrecord = \"Shift+R\"",
            "[hotkeys]\nrecord = \"Ctrl+\"",
            "[hotkeys]\nrecord = \"Ctrl+A+B\"",
            "[hotkeys]\nrecord = \"F25\"",
            "[hotkeys]\nrecord = \"PrintScreen\"",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
