//! Small platform differences: shortcut labels, window chrome, file locations.

pub const IS_MAC: bool = cfg!(target_os = "macos");

/// Width kept free at the left of the top bar for the macOS traffic lights
/// (close / minimise / zoom), which sit over the content when the title bar
/// is transparent.
pub const TRAFFIC_LIGHTS_INSET: f32 = if IS_MAC { 76.0 } else { 0.0 };

/// Per-user settings folder: %APPDATA%\Speedf, ~/Library/Application
/// Support/Speedf, or $XDG_CONFIG_HOME/speedf.
pub fn config_dir() -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    if cfg!(windows) {
        env("APPDATA").map(|d| d.join("Speedf"))
    } else if IS_MAC {
        env("HOME").map(|h| h.join("Library/Application Support/Speedf"))
    } else {
        env("XDG_CONFIG_HOME").or_else(|| env("HOME").map(|h| h.join(".config"))).map(|d| d.join("speedf"))
    }
}

/// Recently opened files, most recent first (File › Recent).
pub fn load_recent() -> Vec<std::path::PathBuf> {
    let Some(f) = config_dir().map(|d| d.join("recent.txt")) else { return Vec::new() };
    std::fs::read_to_string(f)
        .map(|s| s.lines().filter(|l| !l.is_empty()).map(Into::into).collect())
        .unwrap_or_default()
}

pub fn save_recent(list: &[std::path::PathBuf]) {
    if let Some(dir) = config_dir() {
        let _ = std::fs::create_dir_all(&dir);
        let text: Vec<String> = list.iter().map(|p| p.display().to_string()).collect();
        let _ = std::fs::write(dir.join("recent.txt"), text.join("\n"));
    }
}

/// Human label for a Command/Ctrl shortcut: "⌘S" / "⇧⌘S" on macOS,
/// "Ctrl+S" / "Ctrl+Shift+S" elsewhere. `key` is the key name ("S", "+", "F").
pub fn shortcut(key: &str) -> String {
    if IS_MAC {
        format!("⌘{key}")
    } else {
        format!("Ctrl+{key}")
    }
}

pub fn shortcut_shift(key: &str) -> String {
    if IS_MAC {
        format!("⇧⌘{key}")
    } else {
        format!("Ctrl+Shift+{key}")
    }
}

/// Fonts that can show (almost) any character, for text a subset font lacks.
pub fn unicode_font_candidates() -> Vec<std::path::PathBuf> {
    use std::path::PathBuf;
    if IS_MAC {
        [
            "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
            "/Library/Fonts/Arial Unicode.ttf",
            "/System/Library/Fonts/Supplemental/Arial.ttf",
        ]
        .iter()
        .map(PathBuf::from)
        .collect()
    } else if cfg!(windows) {
        let dir = std::env::var("WINDIR").map(PathBuf::from).unwrap_or_else(|_| "C:\\Windows".into()).join("Fonts");
        ["arial.ttf", "segoeui.ttf", "tahoma.ttf"].iter().map(|f| dir.join(f)).collect()
    } else {
        [
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
            "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        ]
        .iter()
        .map(PathBuf::from)
        .collect()
    }
}

/// The installed font whose PostScript name matches a PDF BaseFont such as
/// "ABCDEF+Calibri-Light" or "Calibri,Bold" (subset prefix and separators
/// ignored). Edited text keeps the document's typeface when the embedded
/// subset lacks the new characters, as long as the font is installed.
pub fn system_font_for(base_font: &str) -> Option<std::path::PathBuf> {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::OnceLock;
    static FONTS: OnceLock<HashMap<String, PathBuf>> = OnceLock::new();
    let fonts = FONTS.get_or_init(|| {
        let mut map = HashMap::new();
        let mut dirs: Vec<PathBuf> = Vec::new();
        if IS_MAC {
            dirs.extend(["/System/Library/Fonts", "/System/Library/Fonts/Supplemental", "/Library/Fonts"].map(PathBuf::from));
            if let Some(h) = std::env::var_os("HOME") {
                dirs.push(PathBuf::from(h).join("Library/Fonts"));
            }
        } else if cfg!(windows) {
            dirs.push(std::env::var("WINDIR").map(PathBuf::from).unwrap_or_else(|_| "C:\\Windows".into()).join("Fonts"));
            if let Some(l) = std::env::var_os("LOCALAPPDATA") {
                dirs.push(PathBuf::from(l).join("Microsoft\\Windows\\Fonts"));
            }
        } else {
            dirs.extend(["/usr/share/fonts", "/usr/local/share/fonts"].map(PathBuf::from));
        }
        let mut stack: Vec<(PathBuf, u8)> = dirs.into_iter().map(|d| (d, 0)).collect();
        while let Some((dir, depth)) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    if depth < 3 {
                        stack.push((p, depth + 1));
                    }
                    continue;
                }
                let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
                if ext == "ttf" || ext == "otf" {
                    if let Some(name) = postscript_name(&p) {
                        map.entry(font_key(&name)).or_insert(p);
                    }
                }
            }
        }
        map
    });
    let name = base_font.split_once('+').map_or(base_font, |(prefix, rest)| if prefix.len() == 6 { rest } else { base_font });
    fonts.get(&font_key(name)).cloned()
}

fn font_key(name: &str) -> String {
    name.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_lowercase()).collect()
}

/// nameID 6 from a TrueType/OpenType file's `name` table.
fn postscript_name(path: &std::path::Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let mut head = [0u8; 12];
    f.read_exact(&mut head).ok()?;
    let tables = u16::from_be_bytes([head[4], head[5]]) as usize;
    let mut dir = vec![0u8; tables * 16];
    f.read_exact(&mut dir).ok()?;
    let rec = dir.chunks(16).find(|r| &r[0..4] == b"name")?;
    let off = u32::from_be_bytes(rec[8..12].try_into().ok()?) as u64;
    let len = (u32::from_be_bytes(rec[12..16].try_into().ok()?) as usize).min(1 << 20);
    let mut t = vec![0u8; len];
    f.seek(SeekFrom::Start(off)).ok()?;
    f.read_exact(&mut t).ok()?;
    let be = |i: usize| -> Option<usize> { Some(u16::from_be_bytes([*t.get(i)?, *t.get(i + 1)?]) as usize) };
    let (count, strings) = (be(2)?, be(4)?);
    for r in 0..count {
        let b = 6 + r * 12;
        let (platform, name_id, length, offset) = (be(b)?, be(b + 6)?, be(b + 8)?, be(b + 10)?);
        if name_id != 6 {
            continue;
        }
        let raw = t.get(strings + offset..strings + offset + length)?;
        return Some(match platform {
            0 | 3 => String::from_utf16_lossy(&raw.chunks(2).map(|c| u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)])).collect::<Vec<_>>()),
            _ => raw.iter().map(|&c| c as char).collect(),
        });
    }
    None
}
