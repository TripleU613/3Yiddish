//! Shared model picker catalog, platform filtering, and row formatting for TUI and Slint.
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const HOSTED_LABEL: &str = "Hosted";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Platform {
    pub os: &'static str,
    pub arch: &'static str,
    pub has_omni: bool,
}

impl Platform {
    /// Current target defaults matching the release build matrix (Android and Intel macOS omit Omnilingual).
    pub const fn current() -> Self {
        Self::with_omni(
            !cfg!(target_os = "android")
                && !(cfg!(target_os = "macos") && cfg!(target_arch = "x86_64")),
        )
    }

    pub const fn with_omni(has_omni: bool) -> Self {
        Self {
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            has_omni,
        }
    }

    pub fn supports(&self, engine: &str, exclude_platforms: &[String]) -> bool {
        let pair = format!("{}-{}", self.os, self.arch);
        if exclude_platforms.iter().any(|p| p == self.os || p == &pair) {
            return false;
        }
        match engine {
            "" | "whisper" | "frontier" => true,
            "omnilingual" => self.has_omni,
            _ => false,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct ModelEntry {
    pub version: String,
    pub label: String,
    pub size: u64,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub engine: String,
    #[serde(default)]
    pub installed: bool,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub exclude_platforms: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct CatalogResponse {
    #[serde(default)]
    pub active: Option<String>,
    #[serde(default)]
    pub has_omni: bool,
    #[serde(default)]
    pub models: Vec<ModelEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickerRow {
    pub version: String,
    pub hosted: bool,
    pub name: String,
    pub size_label: String,
    pub tag: String,
    pub subtitle: String,
    pub installed: bool,
    pub active: bool,
    pub state_label: &'static str,
    pub size_bytes: u64,
}

pub fn format_size(bytes: u64) -> String {
    if bytes == 0 {
        return String::new();
    }
    if bytes >= 999_000_000 {
        let gb = bytes as f64 / 1_073_741_824.0;
        if gb < 1.05 {
            return "1 GB".into();
        }
        let tenths = (gb * 10.0).round() as u64;
        if tenths.is_multiple_of(10) {
            format!("{} GB", tenths / 10)
        } else {
            format!("{}.{} GB", tenths / 10, tenths % 10)
        }
    } else {
        let mb = (bytes / 1_048_576).max(1);
        format!("{mb} MB")
    }
}

pub fn format_size_compact(bytes: u64) -> String {
    if bytes == 0 {
        return String::new();
    }
    if bytes >= 999_000_000 {
        let gb = bytes as f64 / 1_073_741_824.0;
        if gb < 1.05 {
            return "1G".into();
        }
        let tenths = (gb * 10.0).round() as u64;
        if tenths.is_multiple_of(10) {
            format!("{}G", tenths / 10)
        } else {
            format!("{}.{}G", tenths / 10, tenths % 10)
        }
    } else {
        let mb = (bytes / 1_048_576).max(1);
        format!("{mb}M")
    }
}

pub fn compact_tag(tag: &str) -> &str {
    match tag.trim() {
        "slow · best loshn koydesh" | "slow, best loshn koydesh" => "slow, LK",
        "best loshn koydesh" => "best LK",
        other => other,
    }
}

pub fn display_subtitle(size_bytes: u64, tag: &str) -> String {
    let size = format_size(size_bytes);
    let tag = tag.trim();
    match (size.is_empty(), tag.is_empty()) {
        (true, true) => String::new(),
        (false, true) => size,
        (true, false) => tag.to_owned(),
        (false, false) => format!("{size} · {tag}"),
    }
}

/// Build the unified picker rows: default `Hosted` first, then eligible local models.
pub fn build_rows(
    entries: &[ModelEntry],
    hosted: bool,
    active_version: Option<&str>,
    platform: &Platform,
) -> Vec<PickerRow> {
    let mut rows = Vec::with_capacity(entries.len() + 1);
    rows.push(PickerRow {
        version: String::new(),
        hosted: true,
        name: HOSTED_LABEL.into(),
        size_label: String::new(),
        tag: String::new(),
        subtitle: String::new(),
        installed: true,
        active: hosted,
        state_label: "",
        size_bytes: 0,
    });
    for entry in entries {
        if !platform.supports(&entry.engine, &entry.exclude_platforms) {
            continue;
        }
        let active = !hosted && active_version.is_some_and(|v| v == entry.version);
        let state_label = if active {
            ""
        } else if entry.installed {
            "Installed"
        } else {
            "Download"
        };
        rows.push(PickerRow {
            version: entry.version.clone(),
            hosted: false,
            name: entry.label.clone(),
            size_label: format_size(entry.size),
            tag: entry.tag.clone(),
            subtitle: display_subtitle(entry.size, &entry.tag),
            installed: entry.installed,
            active,
            state_label,
            size_bytes: entry.size,
        });
    }
    rows
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    if max == 0 {
        return String::new();
    }
    if max == 1 {
        return "…".into();
    }
    let mut out: String = text.chars().take(max - 1).collect();
    out.push('…');
    out
}

/// Format one picker row into `(left, right)` that fits inside `max_cols` terminal cells.
pub fn format_tui_row(row: &PickerRow, max_cols: usize) -> (String, String) {
    if row.hosted {
        let right = if row.active {
            if max_cols >= 48 { "active" } else { "✓" }
        } else {
            ""
        };
        let avail = if right.is_empty() {
            max_cols
        } else {
            max_cols.saturating_sub(right.chars().count() + 1)
        };
        return (truncate_chars(&row.name, avail), right.to_owned());
    }
    let right = if row.active {
        if max_cols >= 48 { "active" } else { "✓" }
    } else if row.installed {
        if max_cols >= 48 { "installed" } else { "ready" }
    } else if max_cols >= 48 {
        "download"
    } else {
        "↓"
    };
    let avail = max_cols.saturating_sub(right.chars().count() + 1);
    let wide = if row.subtitle.is_empty() {
        row.name.clone()
    } else {
        format!("{} · {}", row.name, row.subtitle)
    };
    if wide.chars().count() <= avail {
        return (wide, right.to_owned());
    }
    let csize = format_size_compact(row.size_bytes);
    let ctag = compact_tag(&row.tag);
    let mut parts = vec![row.name.as_str()];
    if !csize.is_empty() {
        parts.push(csize.as_str());
    }
    if !ctag.is_empty() {
        parts.push(ctag);
    }
    let compact = parts.join(" · ");
    if compact.chars().count() <= avail {
        return (compact, right.to_owned());
    }
    let tighter = parts.join(" ");
    if tighter.chars().count() <= avail {
        return (tighter, right.to_owned());
    }
    (truncate_chars(&tighter, avail), right.to_owned())
}

/// Short label shown where the mode label already sits.
pub fn active_chip_label(
    hosted: bool,
    active_label: Option<&str>,
    mode: &str,
    narrow: bool,
) -> String {
    if mode == "Chat" {
        return "Chat".into();
    }
    if hosted {
        return if mode == "Speech to English" {
            "To EN".into()
        } else {
            HOSTED_LABEL.into()
        };
    }
    let Some(label) = active_label.filter(|s| !s.trim().is_empty()) else {
        return "Local".into();
    };
    if !narrow {
        return label.to_owned();
    }
    match label {
        "Frontier 7B" => "7B".into(),
        "Frontier v4" => "v4".into(),
        "Frontier v3" => "v3".into(),
        "Whisper-turbo" => "Whisper".into(),
        "Omnilingual" => "Omni".into(),
        other => truncate_chars(other, 8),
    }
}

pub fn confirm_download(name: &str, bytes: u64) -> (String, String) {
    let size = format_size(bytes);
    let detail = if size.is_empty() {
        "Verified with SHA-256.".into()
    } else {
        format!("{size} · Verified with SHA-256.")
    };
    (format!("Download {name}?"), detail)
}

#[derive(Deserialize)]
struct BundledFile {
    size: u64,
}

#[derive(Deserialize)]
struct BundledManifest {
    version: String,
    #[serde(default)]
    files: Vec<BundledFile>,
    #[serde(default)]
    engine: Option<String>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    tag: Option<String>,
    #[serde(default)]
    exclude_platforms: Vec<String>,
    #[serde(default)]
    catalog: Option<Vec<BundledManifest>>,
}

impl BundledManifest {
    fn into_entry(self) -> ModelEntry {
        ModelEntry {
            label: self.label.unwrap_or_else(|| self.version.clone()),
            size: self.files.iter().map(|f| f.size).sum(),
            tag: self.tag.unwrap_or_default(),
            engine: self.engine.unwrap_or_else(|| "whisper".into()),
            version: self.version,
            installed: false,
            active: false,
            exclude_platforms: self.exclude_platforms,
        }
    }
}

/// Parse the repository's bundled `models/latest.json` (used offline or before the remote index adds `catalog`).
pub fn builtin_catalog() -> Vec<ModelEntry> {
    parse_catalog_json(include_str!("../../../models/latest.json"))
}

pub fn parse_catalog_json(raw: &str) -> Vec<ModelEntry> {
    let Ok(mut root) = serde_json::from_str::<BundledManifest>(raw) else {
        return Vec::new();
    };
    let extra = root.catalog.take().unwrap_or_default();
    let mut out = vec![root.into_entry()];
    let mut seen: HashSet<String> = out.iter().map(|m| m.version.clone()).collect();
    for item in extra {
        if seen.insert(item.version.clone()) {
            out.push(item.into_entry());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entries() -> Vec<ModelEntry> {
        vec![
            ModelEntry {
                version: "2026.12.11-frontier-v2".into(),
                label: "Frontier 7B".into(),
                size: 5_915_834_282,
                tag: String::new(),
                engine: "frontier".into(),
                installed: true,
                active: false,
                exclude_platforms: vec![],
            },
            ModelEntry {
                version: "2026.12.15-frontier-v4".into(),
                label: "Frontier v4".into(),
                size: 8_640_792_362,
                tag: "slow".into(),
                engine: "frontier".into(),
                installed: false,
                active: false,
                exclude_platforms: vec!["android".into()],
            },
            ModelEntry {
                version: "2026.12.13-frontier-v3".into(),
                label: "Frontier v3".into(),
                size: 8_640_792_362,
                tag: "slow · best loshn koydesh".into(),
                engine: "frontier".into(),
                installed: false,
                active: false,
                exclude_platforms: vec!["android".into()],
            },
            ModelEntry {
                version: "2026.11.18-whisper-turbo".into(),
                label: "Whisper-turbo".into(),
                size: 574_926_293,
                tag: "fast".into(),
                engine: "whisper".into(),
                installed: false,
                active: false,
                exclude_platforms: vec![],
            },
            ModelEntry {
                version: "2026.11.18-omni".into(),
                label: "Omnilingual".into(),
                size: 1_031_923_598,
                tag: "fast".into(),
                engine: "omnilingual".into(),
                installed: false,
                active: false,
                exclude_platforms: vec![],
            },
        ]
    }

    #[test]
    fn size_formatting_matches_expected_labels() {
        assert_eq!(format_size(5_915_834_282), "5.5 GB");
        assert_eq!(format_size(8_640_792_362), "8 GB");
        assert_eq!(format_size(1_031_923_598), "1 GB");
        assert_eq!(format_size(574_926_293), "548 MB");
        assert_eq!(format_size(0), "");
    }

    #[test]
    fn hosted_is_first_default_and_never_hardcodes_model_name() {
        let p = Platform {
            os: "linux",
            arch: "x86_64",
            has_omni: true,
        };
        let rows = build_rows(&sample_entries(), true, None, &p);
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[0].name, "Hosted");
        assert!(rows[0].hosted && rows[0].active);
        assert!(!rows[0].name.contains("Frontier"));
        assert!(rows[1..].iter().all(|r| !r.active));
        assert_eq!(rows[1].state_label, "Installed");
        assert_eq!(rows[2].state_label, "Download");
    }

    #[test]
    fn platform_filtering_hides_unsupported_models() {
        let entries = sample_entries();
        let android = Platform {
            os: "android",
            arch: "aarch64",
            has_omni: false,
        };
        let names: Vec<_> = build_rows(&entries, true, None, &android)
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(names, vec!["Hosted", "Frontier 7B", "Whisper-turbo"]);

        let intel_mac = Platform {
            os: "macos",
            arch: "x86_64",
            has_omni: false,
        };
        let names: Vec<_> = build_rows(&entries, true, None, &intel_mac)
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(
            names,
            vec![
                "Hosted",
                "Frontier 7B",
                "Frontier v4",
                "Frontier v3",
                "Whisper-turbo"
            ]
        );

        let win_arm = Platform {
            os: "windows",
            arch: "aarch64",
            has_omni: true,
        };
        assert_eq!(build_rows(&entries, true, None, &win_arm).len(), 6);
    }

    #[test]
    fn tui_rows_fit_both_80x24_and_40x30_without_overflow() {
        let p = Platform {
            os: "linux",
            arch: "x86_64",
            has_omni: true,
        };
        let mut entries = sample_entries();
        for installed in [false, true] {
            for e in &mut entries {
                e.installed = installed;
            }
            for hosted in [true, false] {
                let active = (!hosted).then_some("2026.12.13-frontier-v3");
                let rows = build_rows(&entries, hosted, active, &p);
                for width in [33usize, 57usize] {
                    for row in &rows {
                        let (l, r) = format_tui_row(row, width);
                        let used = l.chars().count()
                            + if r.is_empty() {
                                0
                            } else {
                                1 + r.chars().count()
                            };
                        assert!(
                            used <= width,
                            "row {:?} overflowed {width}: left={l:?} right={r:?} ({used})",
                            row.name
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn chip_label_stays_compact() {
        assert_eq!(active_chip_label(true, None, "Transcribe", false), "Hosted");
        assert_eq!(active_chip_label(true, None, "Transcribe", true), "Hosted");
        assert_eq!(
            active_chip_label(true, None, "Speech to English", false),
            "To EN"
        );
        assert_eq!(
            active_chip_label(false, Some("Frontier v3"), "Chat", false),
            "Chat"
        );
        assert_eq!(
            active_chip_label(false, Some("Frontier v3"), "Transcribe", false),
            "Frontier v3"
        );
        assert_eq!(
            active_chip_label(false, Some("Frontier v3"), "Transcribe", true),
            "v3"
        );
        assert_eq!(
            active_chip_label(false, Some("Whisper-turbo"), "Transcribe", true),
            "Whisper"
        );
    }
}
