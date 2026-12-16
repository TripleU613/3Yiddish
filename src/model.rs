//! The Transcribe model store. GitHub hosts the published models under the release tag
//! `model-latest`: `model.json` there is the main model (version, files, sizes, SHA-256 sums)
//! and names, in `also`, the same kind of file for each further model.
//! Locally: models/<version>/ holds the files, models/current names the active version,
//! models/previous the one before it (kept for an instant rollback) and models/index the
//! versions that were published at the last download (kept, and offered for switching).
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub const DEFAULT_INDEX: &str =
    "https://github.com/TripleU613/3Yiddish/releases/download/model-latest/model.json";

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Manifest {
    pub version: String,
    pub files: Vec<File>,
    #[serde(default)]
    pub min_app_version: Option<String>,
    #[serde(default)]
    pub scores: serde_json::Value,
    /// The model was trained to write plain text, without time marks.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plain_text: bool,
    /// How hard the word check pushes towards the words in the "words" file; absent: off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub word_check: Option<f32>,
    /// Stop a phrase from being written a third time in a row.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub loop_guard: bool,
    /// The kind of model: absent for Whisper (a ggml file), "omnilingual" for an Omnilingual
    /// one (an ONNX file, with its letter table under the role "letters").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    /// A model put here by hand: the check for a newer published model leaves it alone.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local: bool,
    /// The name shown in the app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// In the published main model only: the files (beside it) that describe further models.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<String>,
    /// Short descriptor tag shown in the model picker (e.g. "fast", "slow").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    /// Platforms where this model is hidden (e.g. "android", "macos-x86_64").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_platforms: Vec<String>,
    /// Additional selectable models for switcher-aware clients. Ignored by v0.9.6 and older,
    /// which only read `also` and would otherwise auto-pull same-engine Frontier models.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog: Option<Vec<Manifest>>,
}
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct File {
    /// Role: "transcribe" (whisper.cpp ggml model), "vad" (Silero VAD) or "words" (the word
    /// list for the word check, one word per line).
    pub role: String,
    pub name: String,
    pub size: u64,
    pub sha256: String,
    /// Where to download it, when it is not beside the list (chat's files).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The build of the app it is for (chat's programs); absent: every build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
}

fn index_overridden() -> bool {
    std::env::var_os("THREE_YIDDISH_MODEL_INDEX").is_some()
}

fn index_url() -> String {
    std::env::var("THREE_YIDDISH_MODEL_INDEX").unwrap_or_else(|_| DEFAULT_INDEX.into())
}

/// Models bundled in the repository's `models/latest.json` (used offline or before the remote
/// `model-latest/model.json` includes a `catalog` array).
pub(crate) fn bundled_catalog() -> Vec<Manifest> {
    let Ok(main) = serde_json::from_str::<Manifest>(include_str!("../models/latest.json")) else {
        return Vec::new();
    };
    expand_manifest(main, &[], false)
}

fn strip_index_fields(manifest: &Manifest) -> Manifest {
    let mut clean = manifest.clone();
    clean.also.clear();
    clean.catalog = None;
    clean
}

fn expand_manifest(
    mut main: Manifest,
    also: &[Manifest],
    use_bundled_fallback: bool,
) -> Vec<Manifest> {
    let extra = main.catalog.take();
    main.also.clear();
    let mut all = vec![main];
    let mut push_unique = |m: Manifest| {
        if !all.iter().any(|existing| existing.version == m.version) {
            all.push(strip_index_fields(&m));
        }
    };
    for m in also {
        push_unique(m.clone());
    }
    match extra {
        Some(entries) => {
            for m in entries {
                push_unique(m);
            }
        }
        None if use_bundled_fallback => {
            for m in bundled_catalog() {
                push_unique(m);
            }
        }
        None => {}
    }
    all
}

/// The active model: (version, transcribe model path, VAD model path if shipped).
pub fn current(root: &Path) -> Option<(String, PathBuf, Option<PathBuf>)> {
    let version = std::fs::read_to_string(root.join("current"))
        .ok()?
        .trim()
        .to_owned();
    let dir = root.join(&version);
    let manifest: Manifest =
        serde_json::from_slice(&std::fs::read(dir.join("model.json")).ok()?).ok()?;
    let path = |role: &str| {
        manifest
            .files
            .iter()
            .find(|f| f.role == role)
            .map(|f| dir.join(&f.name))
    };
    let model = path("transcribe").filter(|p| p.is_file())?;
    Some((version, model, path("vad").filter(|p| p.is_file())))
}

/// How the model in this file wants to be run: what the `model.json` beside it says. A model
/// file on its own (no `model.json`) runs with the plain settings.
pub fn settings(model: &Path) -> crate::asr::Settings {
    let is_gguf = model
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("gguf"));
    let Some(dir) = model.parent() else {
        return crate::asr::Settings {
            frontier: is_gguf,
            ..Default::default()
        };
    };
    let Some(manifest) = std::fs::read(dir.join("model.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Manifest>(&bytes).ok())
    else {
        return crate::asr::Settings {
            frontier: is_gguf,
            ..Default::default()
        };
    };
    let file = |role: &str| {
        manifest
            .files
            .iter()
            .find(|f| f.role == role)
            .map(|f| dir.join(&f.name))
            .filter(|p| p.is_file())
    };
    crate::asr::Settings {
        plain_text: manifest.plain_text,
        word_weight: manifest.word_check.unwrap_or(0.0),
        words: file("words"),
        loop_guard: manifest.loop_guard,
        omnilingual: manifest.engine.as_deref() == Some("omnilingual"),
        letters: file("letters"),
        frontier: manifest.engine.as_deref() == Some("frontier") || is_gguf,
    }
}

fn manifest_of(dir: &Path) -> Option<Manifest> {
    serde_json::from_slice(&std::fs::read(dir.join("model.json")).ok()?).ok()
}

/// Can this build run the model? Respects compiled engines and per-model platform exclusions.
fn runs_here(manifest: &Manifest) -> bool {
    let platform = three_yiddish_client::models::Platform::with_omni(cfg!(feature = "omni"));
    platform.supports(
        manifest.engine.as_deref().unwrap_or("whisper"),
        &manifest.exclude_platforms,
    )
}

/// The versions that were published at the last download; none before the first one.
fn listed(root: &Path) -> Vec<String> {
    std::fs::read_to_string(root.join("index"))
        .map(|text| text.split_whitespace().map(str::to_owned).collect())
        .unwrap_or_default()
}

/// Every model on disk that can be run and switched to: (version, the name to show), in a
/// fixed order. Once a download has said what is published, an older model kept only for
/// rolling back is not among them.
pub fn installed(root: &Path) -> Vec<(String, String)> {
    let listed = listed(root);
    let now = std::fs::read_to_string(root.join("current")).unwrap_or_default();
    let mut found: Vec<(String, String)> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let manifest = manifest_of(&entry.path())?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !runs_here(&manifest)
                || !(listed.is_empty()
                    || manifest.local
                    || name == now.trim()
                    || listed.contains(&name))
            {
                return None;
            }
            let model = manifest.files.iter().find(|f| f.role == "transcribe")?;
            entry.path().join(&model.name).is_file().then(|| {
                let label = manifest.label.unwrap_or_else(|| manifest.version.clone());
                (entry.file_name().to_string_lossy().into_owned(), label)
            })
        })
        .collect();
    found.sort();
    found
}

/// Whether the active model was put here by hand (not the published one).
pub fn current_is_local(root: &Path) -> bool {
    current(root)
        .and_then(|(version, ..)| manifest_of(&root.join(version)))
        .is_some_and(|m| m.local)
}

/// Make the next installed model the active one; returns its (version, name). Nothing is
/// deleted. With one model installed it stays as it is.
pub fn switch_next(root: &Path) -> Result<(String, String)> {
    let all = installed(root);
    let now = current(root).map(|(v, ..)| v);
    let at = all.iter().position(|(v, _)| Some(v) == now.as_ref());
    let next = all
        .get(at.map_or(0, |i| (i + 1) % all.len().max(1)))
        .context("No model installed")?
        .clone();
    if Some(&next.0) != now.as_ref() {
        if let Some(old) = now {
            write_atomic(&root.join("previous"), &old)?;
        }
        write_atomic(&root.join("current"), &next.0)?;
    }
    Ok(next)
}

pub(crate) fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        && !name.starts_with('.')
}

pub(crate) fn version_newer(have: &str, want: &str) -> bool {
    let parse = |v: &str| {
        v.trim_start_matches('v')
            .split('.')
            .map(|p| p.parse::<u64>().unwrap_or(0))
            .collect::<Vec<_>>()
    };
    parse(want) > parse(have)
}

/// A download error in one plain line: no connection is said as such, without the chain of
/// causes underneath it.
pub fn plain_error(error: &anyhow::Error) -> String {
    let offline = error.chain().any(|cause| {
        cause
            .downcast_ref::<reqwest::Error>()
            .is_some_and(|e| e.is_connect() || e.is_timeout())
    });
    if offline {
        "No internet connection; try again later.".into()
    } else {
        format!("{error:#}")
    }
}

/// The published models this build can run: where their files are, and the main one first.
fn published() -> Result<(String, Vec<Manifest>)> {
    let overridden = index_overridden();
    let index = index_url();
    let base = index
        .rsplit_once('/')
        .map_or(index.as_str(), |(b, _)| b)
        .to_owned();
    let read = |url: &str| -> Result<Manifest> {
        serde_json::from_reader(http_get(url)?.take(1024 * 1024))
            .context("The model index is not valid")
    };
    let main = read(&index)?;
    let mut also = Vec::new();
    for name in &main.also {
        if !safe_name(name) {
            bail!("The model index has unsafe names");
        }
        also.push(read(&format!("{base}/{name}"))?);
    }
    let mut all = expand_manifest(main, &also, !overridden);
    all.retain(runs_here);
    Ok((base, all))
}

/// Are all of the model's files on disk, at their full size?
fn complete(root: &Path, manifest: &Manifest) -> bool {
    let dir = root.join(&manifest.version);
    dir.join("model.json").is_file()
        && manifest.files.iter().all(|f| {
            std::fs::metadata(dir.join(&f.name)).is_ok_and(|m| m.is_file() && m.len() == f.size)
        })
}

/// Installed model version names on disk (sorted). Keyed by version, not engine, so multiple
/// Frontier models (7B, v3, v4) coexist without clobbering or auto-pulling each other.
fn installed_versions(root: &Path) -> Vec<String> {
    let mut versions: Vec<String> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| manifest_of(&entry.path()).map(|m| m.version))
        .collect();
    versions.sort();
    versions.dedup();
    versions
}

/// Published models from `all` that should be downloaded/repaired for `root`:
/// either matching an already-installed version, or migrating to `all[0]` when none of the
/// installed versions remain published (e.g. an older retired release).
fn update_candidates<'a>(root: &Path, all: &'a [Manifest]) -> Vec<&'a Manifest> {
    let have = installed_versions(root);
    let any_installed_still_published = all.iter().any(|p| have.contains(&p.version));
    if have.is_empty() || !any_installed_still_published {
        all.first().into_iter().collect()
    } else {
        all.iter().filter(|m| have.contains(&m.version)).collect()
    }
}

fn wanted_from(root: &Path, all: &[Manifest]) -> bool {
    update_candidates(root, all)
        .into_iter()
        .any(|m| !complete(root, m))
}

/// Is there a newer version of an installed model, or a replacement engine when existing ones
/// are retired?
pub fn wanted(root: &Path) -> Result<bool> {
    Ok(wanted_from(root, &published()?.1))
}

/// A model that can be picked in the app: published, or already on disk.
#[derive(Clone, Debug, PartialEq)]
pub struct Listing {
    pub version: String,
    /// The name shown in the app.
    pub label: String,
    /// Bytes to download (all of its files).
    pub size: u64,
    pub installed: bool,
    /// Short descriptor tag (e.g. "fast", "slow").
    pub tag: Option<String>,
    /// Engine name ("frontier", "whisper", "omnilingual").
    pub engine: String,
}

fn catalog_from(root: &Path, manifests: Vec<Manifest>) -> Vec<Listing> {
    let on_disk = installed(root);
    let mut list: Vec<Listing> = manifests
        .into_iter()
        .filter(runs_here)
        .map(|m| Listing {
            installed: complete(root, &m),
            label: m.label.clone().unwrap_or_else(|| m.version.clone()),
            size: m.files.iter().map(|f| f.size).sum(),
            tag: m.tag,
            engine: m.engine.unwrap_or_else(|| "whisper".into()),
            version: m.version,
        })
        .collect();
    for (version, label) in on_disk {
        if !list.iter().any(|l| l.version == version) {
            let m = manifest_of(&root.join(&version));
            let size = m
                .as_ref()
                .map(|m| m.files.iter().map(|f| f.size).sum())
                .unwrap_or(0);
            let engine = m
                .as_ref()
                .and_then(|m| m.engine.clone())
                .unwrap_or_else(|| "whisper".into());
            let tag = m.and_then(|m| m.tag);
            list.push(Listing {
                version,
                label,
                size,
                installed: true,
                tag,
                engine,
            });
        }
    }
    list
}

/// Synchronous catalog with no network traffic (bundled models when un-overridden, plus on-disk).
pub fn catalog_offline(root: &Path) -> Vec<Listing> {
    let manifests = if index_overridden() {
        Vec::new()
    } else {
        bundled_catalog()
    };
    catalog_from(root, manifests)
}

/// Every model this build can run, published or on disk, the main published one first.
/// Without a connection, falls back to the bundled catalog (unless overridden) plus on-disk models.
pub fn catalog(root: &Path) -> Vec<Listing> {
    let manifests = match published() {
        Ok((_, all)) => all,
        Err(_) if !index_overridden() => bundled_catalog(),
        Err(_) => Vec::new(),
    };
    catalog_from(root, manifests)
}

/// Shared catalog payload for CLI JSON output and the TUI/Slint switcher.
pub fn catalog_response(
    root: &Path,
    online: bool,
) -> three_yiddish_client::models::CatalogResponse {
    let active = current(root).map(|(v, ..)| v);
    let list = if online {
        catalog(root)
    } else {
        catalog_offline(root)
    };
    let models = list
        .into_iter()
        .map(|l| three_yiddish_client::models::ModelEntry {
            active: active.as_deref() == Some(l.version.as_str()),
            version: l.version,
            label: l.label,
            size: l.size,
            tag: l.tag.unwrap_or_default(),
            engine: l.engine,
            installed: l.installed,
            exclude_platforms: Vec::new(),
        })
        .collect();
    three_yiddish_client::models::CatalogResponse {
        active,
        has_omni: cfg!(feature = "omni"),
        models,
    }
}

/// Display label of the active installed model, if any.
pub fn current_label(root: &Path) -> Option<String> {
    let (version, ..) = current(root)?;
    let label = manifest_of(&root.join(&version))
        .and_then(|m| m.label)
        .unwrap_or(version);
    Some(label)
}

/// Make an installed model the active one.
pub fn use_version(root: &Path, version: &str) -> Result<()> {
    if !installed(root).iter().any(|(v, _)| v == version) {
        bail!("That model is not on this computer");
    }
    activate(root, version)
}

fn file_url(base: &str, file: &File) -> Result<String> {
    match file.url.as_deref() {
        Some(url) => {
            let ok = url.starts_with("https://")
                || url.starts_with("http://127.0.0.1")
                || url.starts_with("http://localhost");
            if !ok {
                bail!("Unsafe download URL for {}", file.name);
            }
            Ok(url.to_owned())
        }
        None => Ok(format!("{base}/{}", file.name)),
    }
}

/// Download one published model and make it the active one.
pub fn pull_one(
    root: &Path,
    version: &str,
    progress: &mut dyn FnMut(&str, u64, u64),
) -> Result<String> {
    let (base, all) = published()?;
    if !all.iter().any(|m| m.version == version) {
        bail!("That model is no longer published; try again later");
    }
    install(
        root,
        &all,
        Some(&|m: &Manifest| m.version == version),
        &mut |file, part, progress| {
            let url = file_url(&base, file)?;
            download(&url, part, file.size, progress)
        },
        progress,
    )?;
    // Asked for by name: it is the one wanted now.
    activate(root, version)?;
    Ok(version.to_owned())
}

/// Download the newer versions of the kinds of model on disk (or the new replacement main
/// model when existing engines are retired), keeping the active model where still published.
pub fn pull_updates(root: &Path, progress: &mut dyn FnMut(&str, u64, u64)) -> Result<String> {
    let (base, all) = published()?;
    pull_updates_from(
        root,
        &all,
        &mut |file, part, p| {
            let url = file_url(&base, file)?;
            download(&url, part, file.size, p)
        },
        progress,
    )
}

fn pull_updates_from(
    root: &Path,
    all: &[Manifest],
    fetch: Fetch,
    progress: &mut dyn FnMut(&str, u64, u64),
) -> Result<String> {
    let chosen: Vec<String> = update_candidates(root, all)
        .into_iter()
        .map(|m| m.version.clone())
        .collect();
    let pick = |m: &Manifest| chosen.iter().any(|v| v == &m.version);
    install(root, all, Some(&pick), fetch, progress)
}

/// Download the main published model (or verify/update already-installed published versions)
/// without silently pulling unrelated variants from the catalog.
pub fn pull(root: &Path, progress: &mut dyn FnMut(&str, u64, u64)) -> Result<String> {
    pull_updates(root, progress)
}

/// Download and activate a single gated Frontier GGUF using a short-lived signed HTTPS URL
/// returned by `GET /api/v1/models/latest`. The signed URL is never included in error messages.
pub fn pull_gated(
    root: &Path,
    version: &str,
    filename: &str,
    size: u64,
    sha256: &str,
    signed_url: &str,
    progress: &mut dyn FnMut(&str, u64, u64),
) -> Result<String> {
    if !signed_url.starts_with("https://") {
        bail!("Invalid model download URL");
    }
    if !safe_name(version) || !safe_name(filename) {
        bail!("Invalid model metadata");
    }
    let manifest = Manifest {
        version: version.to_owned(),
        files: vec![File {
            role: "transcribe".into(),
            name: filename.to_owned(),
            size,
            sha256: sha256.to_ascii_lowercase(),
            url: None,
            platform: None,
        }],
        plain_text: true,
        engine: Some("frontier".into()),
        label: Some("Frontier v4".into()),
        ..Default::default()
    };
    // Preserve existing listed versions so a single gated download does not tidy away other
    // installed Frontier/Whisper/Omnilingual variants.
    install_inner(
        root,
        &[manifest],
        None,
        true,
        &mut |_file, part, progress| {
            download(signed_url, part, size, progress).map_err(|_| {
                anyhow::anyhow!(
                    "Model download interrupted. Re-run `3yiddish model pull` to resume."
                )
            })
        },
        progress,
    )?;
    activate(root, version)?;
    Ok(version.to_owned())
}

/// Gets one file of a model into the given place, reporting the bytes done.
type Fetch<'a> = &'a mut dyn FnMut(&File, &Path, &mut dyn FnMut(u64)) -> Result<()>;

/// Which of the published models to download; None: all of them.
type Pick<'a> = Option<&'a dyn Fn(&Manifest) -> bool>;

/// Put the published models `all` (main one first) on disk, getting each file with `fetch`.
/// With `pick`, only the models it picks.
fn install(
    root: &Path,
    all: &[Manifest],
    pick: Pick,
    fetch: Fetch,
    progress: &mut dyn FnMut(&str, u64, u64),
) -> Result<String> {
    install_inner(root, all, pick, false, fetch, progress)
}

fn install_inner(
    root: &Path,
    all: &[Manifest],
    pick: Pick,
    merge_index: bool,
    fetch: Fetch,
    progress: &mut dyn FnMut(&str, u64, u64),
) -> Result<String> {
    let main = all.first().context("The model index names no model")?;
    for manifest in all {
        if !safe_name(&manifest.version) || manifest.files.iter().any(|f| !safe_name(&f.name)) {
            bail!("The model index has unsafe names");
        }
        if let Some(min) = &manifest.min_app_version
            && version_newer(env!("CARGO_PKG_VERSION"), min)
        {
            bail!("This model needs 3Yiddish {min} or newer; run `3yiddish update` first");
        }
    }
    std::fs::create_dir_all(root)?;
    let versions: Vec<&str> = all.iter().map(|m| m.version.as_str()).collect();
    if merge_index {
        let mut merged = listed(root);
        for v in &versions {
            if !merged.iter().any(|existing| existing == v) {
                merged.push((*v).to_owned());
            }
        }
        write_atomic(&root.join("index"), &merged.join("\n"))?;
    } else {
        write_atomic(&root.join("index"), &versions.join("\n"))?;
    }
    let chosen: Vec<&Manifest> = all.iter().filter(|m| pick.is_none_or(|p| p(m))).collect();
    for &manifest in &chosen {
        let dir = root.join(&manifest.version);
        if !complete(root, manifest) {
            std::fs::create_dir_all(&dir)?;
            for f in &manifest.files {
                let target = dir.join(&f.name);
                if target.is_file() && sha256_file(&target)? == f.sha256 {
                    continue;
                }
                let part = dir.join(format!("{}.part", f.name));
                fetch(f, &part, &mut |done| progress(&f.name, done, f.size))?;
                let got = sha256_file(&part)?;
                if got != f.sha256 {
                    let _ = std::fs::remove_file(&part);
                    bail!("{} failed its checksum; try again", f.name);
                }
                std::fs::rename(&part, &target)?;
            }
            let stored = strip_index_fields(manifest);
            std::fs::write(dir.join("model.json"), serde_json::to_vec_pretty(&stored)?)?;
        }
        // Keep the user's explicit active choice (and any hand-installed local model). Only
        // switch automatically on first install or when the active published version is retired.
        let now = current(root).map(|(v, ..)| v);
        let takes_over = match &now {
            None => true,
            Some(v) if versions.contains(&v.as_str()) => false,
            Some(v) if manifest_of(&root.join(v)).is_some_and(|m| m.local) => false,
            Some(_) => manifest.version == main.version,
        };
        if takes_over {
            activate(root, &manifest.version)?;
        }
    }
    // Keep `previous` intact so rollback always works; drop only if missing or unrunnable here.
    if let Ok(prev) = std::fs::read_to_string(root.join("previous")) {
        let prev = prev.trim();
        let unusable = !prev.is_empty()
            && (!root.join(prev).is_dir()
                || manifest_of(&root.join(prev)).is_some_and(|pm| !pm.local && !runs_here(&pm)));
        if unusable {
            let _ = std::fs::remove_file(root.join("previous"));
        }
    }
    tidy(root);
    current(root)
        .map(|(v, ..)| v)
        .context("The model did not install")
}

/// Point `current` at a version, keep the old one as `previous`, delete what is left over.
fn activate(root: &Path, version: &str) -> Result<()> {
    let old = std::fs::read_to_string(root.join("current"))
        .ok()
        .map(|s| s.trim().to_owned());
    if let Some(old) = old.as_deref().filter(|o| *o != version) {
        write_atomic(&root.join("previous"), old)?;
    }
    write_atomic(&root.join("current"), version)?;
    tidy(root);
    Ok(())
}

/// Summary of an installed Transcribe model under `root`.
#[derive(Clone, Debug)]
pub struct ModelSummary {
    pub version: String,
    pub label: String,
    pub active: bool,
    pub local: bool,
    pub engine: String,
    pub path: PathBuf,
    pub size: u64,
    pub gguf: Option<serde_json::Value>,
}

/// Inspect every usable installed model on disk (sorted by version, active flagged).
pub fn detailed_list(root: &Path) -> Vec<ModelSummary> {
    let now = current(root).map(|(v, ..)| v);
    let mut out: Vec<ModelSummary> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let version = entry.file_name().to_string_lossy().into_owned();
            let manifest = manifest_of(&entry.path())?;
            if !runs_here(&manifest) {
                return None;
            }
            let file = manifest.files.iter().find(|f| f.role == "transcribe")?;
            let path = entry.path().join(&file.name);
            let meta = std::fs::metadata(&path).ok()?;
            if !meta.is_file() {
                return None;
            }
            let engine = manifest.engine.clone().unwrap_or_else(|| {
                if path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("gguf"))
                {
                    "frontier".to_owned()
                } else {
                    "whisper".to_owned()
                }
            });
            let gguf = if engine == "frontier" {
                crate::frontier::inspect(&path).ok()
            } else {
                None
            };
            Some(ModelSummary {
                active: now.as_deref() == Some(version.as_str()),
                label: manifest.label.unwrap_or_else(|| manifest.version.clone()),
                version,
                local: manifest.local,
                engine,
                path,
                size: meta.len(),
                gguf,
            })
        })
        .collect();
    out.sort_by(|a, b| a.version.cmp(&b.version));
    out
}

/// Look up a specific installed model version by name under `root`.
pub fn get_version(root: &Path, version: &str) -> Option<(String, PathBuf, Option<PathBuf>)> {
    if !safe_name(version) {
        return None;
    }
    let dir = root.join(version);
    let manifest = manifest_of(&dir)?;
    let path = |role: &str| {
        manifest
            .files
            .iter()
            .find(|f| f.role == role)
            .map(|f| dir.join(&f.name))
            .filter(|p| p.is_file())
    };
    let model = path("transcribe")?;
    Some((version.to_owned(), model, path("vad")))
}

/// Validate a local Frontier `.gguf` file, install it into `root/<version>/`, and activate it.
pub fn install_local_gguf(
    root: &Path,
    src: &Path,
    version: Option<&str>,
    label: Option<&str>,
    vad: Option<&Path>,
) -> Result<String> {
    if !src.is_file() {
        bail!("Model file does not exist: {}", src.display());
    }
    let info = crate::frontier::inspect(src)?;
    if info["architecture"].as_str() != Some("omnilingual_wav2vec2_llama") {
        bail!(
            "Unsupported GGUF architecture: {}",
            info["architecture"].as_str().unwrap_or("unknown")
        );
    }

    let raw_name = src
        .file_name()
        .and_then(|s| s.to_str())
        .context("Invalid GGUF filename")?;
    let default_ver = src
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("frontier-local")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || ". _-".contains(c) && c != ' ' {
                c
            } else {
                '-'
            }
        })
        .collect::<String>();
    let ver = version
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or(default_ver);
    if !safe_name(&ver) {
        bail!("Invalid model name '{ver}'; use letters, digits, '.', '_' or '-'");
    }

    let dir = root.join(&ver);
    std::fs::create_dir_all(&dir)?;
    let dst = dir.join(raw_name);
    let same_file = std::fs::canonicalize(src)
        .ok()
        .zip(std::fs::canonicalize(&dst).ok())
        .is_some_and(|(a, b)| a == b);
    if !same_file {
        let tmp = dir.join(format!("{raw_name}.part"));
        std::fs::copy(src, &tmp)?;
        std::fs::rename(&tmp, &dst)?;
    }

    let size = std::fs::metadata(&dst)?.len();
    let sha256 = sha256_file(&dst)?;
    let mut files = vec![File {
        role: "transcribe".into(),
        name: raw_name.to_owned(),
        size,
        sha256,
        ..Default::default()
    }];

    let vad_src = vad.map(Path::to_path_buf).or_else(|| {
        src.parent()
            .map(|p| p.join("vad.bin"))
            .filter(|p| p.is_file())
    });
    if let Some(vs) = vad_src {
        if !vs.is_file() {
            bail!("VAD file does not exist: {}", vs.display());
        }
        let vad_dst = dir.join("vad.bin");
        let same_vad = std::fs::canonicalize(&vs)
            .ok()
            .zip(std::fs::canonicalize(&vad_dst).ok())
            .is_some_and(|(a, b)| a == b);
        if !same_vad {
            let tmp = dir.join("vad.bin.part");
            std::fs::copy(&vs, &tmp)?;
            std::fs::rename(&tmp, &vad_dst)?;
        }
        files.push(File {
            role: "vad".into(),
            name: "vad.bin".into(),
            size: std::fs::metadata(&vad_dst)?.len(),
            sha256: sha256_file(&vad_dst)?,
            ..Default::default()
        });
    }

    let model_label = label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            info["name"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "3Yiddish Frontier 7B v2".to_owned());

    let manifest = Manifest {
        version: ver.clone(),
        files,
        plain_text: true,
        engine: Some("frontier".into()),
        local: true,
        label: Some(model_label),
        ..Default::default()
    };
    let json = serde_json::to_string_pretty(&manifest)? + "\n";
    write_atomic(&dir.join("model.json"), &json)?;
    activate(root, &ver)?;
    Ok(ver)
}

/// Delete the models nobody needs: not the active one, not the one before it, not one that
/// is published, and never one put here by hand.
fn tidy(root: &Path) {
    let read = |name: &str| {
        std::fs::read_to_string(root.join(name))
            .ok()
            .map(|s| s.trim().to_owned())
    };
    let mut keep = listed(root);
    keep.extend(read("current"));
    keep.extend(read("previous"));
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let local = manifest_of(&entry.path()).is_some_and(|m| m.local);
        if entry.path().is_dir() && !local && !keep.contains(&name) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Delete an installed (non-active) model directory from `root` and clear stale `previous`.
pub fn remove(root: &Path, version: &str) -> Result<()> {
    if !safe_name(version) {
        bail!("Invalid model version name '{version}'");
    }
    if current(root).is_some_and(|(cur, ..)| cur == version) {
        bail!("Cannot remove the active model '{version}'; switch or rollback first");
    }
    let dir = root.join(version);
    if !dir.is_dir() {
        bail!("Model '{version}' is not installed");
    }
    std::fs::remove_dir_all(&dir).with_context(|| format!("Failed deleting model '{version}'"))?;
    if let Ok(prev) = std::fs::read_to_string(root.join("previous"))
        && prev.trim() == version
    {
        let _ = std::fs::remove_file(root.join("previous"));
    }
    Ok(())
}

/// Swap back to the previous model.
pub fn rollback(root: &Path) -> Result<String> {
    let previous = std::fs::read_to_string(root.join("previous"))
        .context("No previous model to roll back to")?;
    let previous = previous.trim().to_owned();
    if !root.join(&previous).is_dir() {
        bail!("The previous model is no longer on disk");
    }
    activate(root, &previous)?;
    Ok(previous)
}

fn write_atomic(path: &Path, text: &str) -> Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

pub(crate) fn sha256_file(path: &Path) -> Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Blocking HTTPS GET that follows GitHub's redirect to its download CDN.
pub(crate) fn http_get(url: &str) -> Result<Box<dyn Read + Send>> {
    let client = reqwest::blocking::Client::builder()
        .user_agent(concat!("3yiddish/", env!("CARGO_PKG_VERSION")))
        .build()?;
    let response = client
        .get(url)
        .send()?
        .error_for_status()
        .with_context(|| format!("Cannot reach {url}"))?;
    Ok(Box::new(response))
}

/// Download with resume: continues a `.part` file with an HTTP Range request.
pub(crate) fn download(
    url: &str,
    part: &Path,
    size: u64,
    progress: &mut dyn FnMut(u64),
) -> Result<()> {
    let have = std::fs::metadata(part).map(|m| m.len()).unwrap_or(0);
    if have > size {
        std::fs::remove_file(part)?;
    }
    let have = std::fs::metadata(part).map(|m| m.len()).unwrap_or(0);
    if have == size {
        return Ok(());
    }
    let client = reqwest::blocking::Client::builder()
        .user_agent(concat!("3yiddish/", env!("CARGO_PKG_VERSION")))
        .timeout(None)
        .build()?;
    let mut response = client
        .get(url)
        .header("Range", format!("bytes={have}-"))
        .send()?
        .error_for_status()?;
    let resumed = response.status() == reqwest::StatusCode::PARTIAL_CONTENT;
    let mut out = std::fs::OpenOptions::new()
        .create(true)
        .append(resumed)
        .write(true)
        .truncate(!resumed)
        .open(part)?;
    let mut done = if resumed { have } else { 0 };
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = response.read(&mut buf)?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
        done += n as u64;
        if done > size {
            bail!("Download is larger than the index says");
        }
        progress(done);
    }
    out.flush()?;
    if done != size {
        bail!("Download stopped early; run it again to resume");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn activates_keeps_previous_and_rolls_back() {
        let root = std::env::temp_dir().join(format!("3y-models-{}", uuid::Uuid::new_v4()));
        for v in ["1", "2", "3"] {
            let dir = root.join(v);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("m.bin"), v).unwrap();
            let manifest = Manifest {
                version: v.into(),
                files: vec![File {
                    role: "transcribe".into(),
                    name: "m.bin".into(),
                    size: 1,
                    sha256: String::new(),
                    ..Default::default()
                }],
                min_app_version: None,
                scores: serde_json::Value::Null,
                plain_text: v == "3",
                word_check: (v == "3").then_some(2.5),
                loop_guard: v == "3",
                engine: None,
                local: false,
                label: None,
                also: vec![],
                ..Default::default()
            };
            std::fs::write(
                dir.join("model.json"),
                serde_json::to_vec(&manifest).unwrap(),
            )
            .unwrap();
            activate(&root, v).unwrap();
        }
        assert_eq!(current(&root).unwrap().0, "3");
        // Each model carries its own way of being run; an older one has none.
        let new = settings(&root.join("3").join("m.bin"));
        assert!(new.plain_text && new.loop_guard && new.word_weight == 2.5);
        assert!(new.words.is_none(), "no word list file was shipped");
        let old = settings(&root.join("2").join("m.bin"));
        assert!(!old.plain_text && !old.loop_guard && old.word_weight == 0.0);
        assert!(
            !root.join("1").exists(),
            "only current and previous are kept"
        );
        assert_eq!(rollback(&root).unwrap(), "2");
        assert_eq!(current(&root).unwrap().0, "2");
        // Switching walks through what is installed and back, deleting nothing.
        assert_eq!(installed(&root).len(), 2);
        assert_eq!(switch_next(&root).unwrap().0, "3");
        assert_eq!(switch_next(&root).unwrap().0, "2");
        assert!(root.join("3").exists() && !current_is_local(&root));
        assert!(safe_name("ggml-q5_0.bin") && !safe_name("../x") && !safe_name(".hidden"));
        assert!(version_newer("0.1.0", "0.2.0") && !version_newer("0.2.0", "0.1.9"));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A published model whose one file holds its own name.
    fn published_model(version: &str, engine: Option<&str>) -> Manifest {
        let sum = Sha256::digest(version.as_bytes());
        Manifest {
            version: version.into(),
            files: vec![File {
                role: "transcribe".into(),
                name: format!("{version}.bin"),
                size: version.len() as u64,
                sha256: sum.iter().map(|b| format!("{b:02x}")).collect(),
                ..Default::default()
            }],
            min_app_version: None,
            scores: serde_json::Value::Null,
            plain_text: false,
            word_check: None,
            loop_guard: false,
            engine: engine.map(str::to_owned),
            local: false,
            label: None,
            also: vec![],
            ..Default::default()
        }
    }

    /// Install `all`; returns the active version and how many files were downloaded.
    fn get(root: &Path, all: &[Manifest]) -> (String, usize) {
        let mut fetched = 0;
        let active = install(
            root,
            all,
            None,
            &mut |file, part, _| {
                fetched += 1;
                Ok(std::fs::write(part, file.name.trim_end_matches(".bin"))?)
            },
            &mut |_, _, _| {},
        )
        .unwrap();
        (active, fetched)
    }

    #[test]
    fn two_published_models_live_side_by_side() {
        let root = std::env::temp_dir().join(format!("3y-models-{}", uuid::Uuid::new_v4()));
        let omni = Some("omnilingual");
        // Someone with the one old model: the new main model takes over, the second comes too.
        let old = published_model("old", None);
        assert_eq!(get(&root, std::slice::from_ref(&old)), ("old".into(), 1));
        let first = [published_model("w1", None), published_model("o1", omni)];
        assert_eq!(get(&root, &first), ("w1".into(), 2));
        assert!(root.join("o1/o1.bin").is_file() && root.join("old").is_dir());
        // The old one is kept for rolling back, but is not one of the models to switch to.
        let shown = if cfg!(feature = "omni") { 2 } else { 1 };
        assert_eq!(installed(&root).len(), shown);
        assert!(installed(&root).iter().all(|(v, _)| v != "old"));
        // Nothing to get, and whoever uses the second model stays on it.
        write_atomic(&root.join("current"), "o1").unwrap();
        assert_eq!(get(&root, &first), ("o1".into(), 0));
        assert!(root.join("w1/w1.bin").is_file());
        // A file that went missing is fetched again without changing the model in use.
        std::fs::remove_file(root.join("w1/w1.bin")).unwrap();
        assert_eq!(get(&root, &first), ("o1".into(), 1));
        // New versions of both: when the active version (o1) is retired, `main` (w2) takes over
        // while keeping o1 in `previous` when this build can run it (so rollback stays intact).
        let second = [published_model("w2", None), published_model("o2", omni)];
        assert_eq!(get(&root, &second), ("w2".into(), 2));
        assert!(root.join("w2").is_dir());
        assert!(!root.join("w1").exists() && !root.join("old").exists());
        if cfg!(feature = "omni") {
            assert!(root.join("o1").is_dir());
            assert_eq!(rollback(&root).unwrap(), "o1");
        } else {
            assert!(!root.join("o1").exists());
        }
        assert!(root.join("w2").is_dir() && root.join("o2").is_dir());
        // A main model alone again: the retired second model's user moves to it.
        let third = [published_model("w3", None)];
        assert_eq!(get(&root, &third), ("w3".into(), 1));
        // A first install: the main model is the active one.
        let fresh = root.join("fresh");
        assert_eq!(get(&fresh, &second), ("w2".into(), 2));
        // A file that does not match its checksum is refused and nothing is activated.
        let empty = root.join("empty");
        let result = install(
            &empty,
            &third,
            None,
            &mut |_, part, _| Ok(std::fs::write(part, "something else")?),
            &mut |_, _, _| {},
        );
        assert!(result.is_err() && current(&empty).is_none());
        // Picking one model downloads only that one; the rest stay published, not fetched.
        let picked = root.join("picked");
        let mut fetched = 0;
        install(
            &picked,
            &second,
            Some(&|m: &Manifest| m.engine.is_none()),
            &mut |file, part, _| {
                fetched += 1;
                Ok(std::fs::write(part, file.name.trim_end_matches(".bin"))?)
            },
            &mut |_, _, _| {},
        )
        .unwrap();
        assert_eq!(fetched, 1);
        assert!(root.join("picked/w2").is_dir() && !root.join("picked/o2").exists());
        assert_eq!(installed_versions(&picked), vec!["w2".to_owned()]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn detailed_list_and_install_local_gguf_validate_inputs() {
        let root = std::env::temp_dir().join(format!("3y-localgguf-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();

        let bad_file = root.join("not-a-model.gguf");
        std::fs::write(&bad_file, b"BADGGUF").unwrap();
        assert!(install_local_gguf(&root, &bad_file, Some("test-v"), None, None).is_err());

        let m1 = published_model("w1", None);
        let dir1 = root.join("w1");
        std::fs::create_dir_all(&dir1).unwrap();
        std::fs::write(dir1.join("w1.bin"), "w1").unwrap();
        std::fs::write(dir1.join("model.json"), serde_json::to_string(&m1).unwrap()).unwrap();
        write_atomic(&root.join("current"), "w1").unwrap();

        let list = detailed_list(&root);
        assert_eq!(list.len(), 1);
        assert!(list[0].active);
        assert_eq!(list[0].engine, "whisper");
        assert!(get_version(&root, "w1").is_some());
        assert!(get_version(&root, "missing").is_none());

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn migrating_to_frontier_only_offers_update_and_cleans_retired_models() {
        let root = std::env::temp_dir().join(format!("3y-migrate-{}", uuid::Uuid::new_v4()));
        let old_all = [
            published_model("2026.11.18", None),
            published_model("2026.11.18-omni", Some("omnilingual")),
        ];
        get(&root, &old_all);
        if cfg!(feature = "omni") {
            activate(&root, "2026.11.18-omni").unwrap();
        }
        assert!(root.join("2026.11.18").is_dir());

        let frontier_all = [published_model("2026.12.11-frontier-v2", Some("frontier"))];
        assert!(wanted_from(&root, &frontier_all));

        let active = pull_updates_from(
            &root,
            &frontier_all,
            &mut |file, part, _| Ok(std::fs::write(part, file.name.trim_end_matches(".bin"))?),
            &mut |_, _, _| {},
        )
        .unwrap();
        assert_eq!(active, "2026.12.11-frontier-v2");
        assert!(!wanted_from(&root, &frontier_all));
        assert!(root.join("2026.12.11-frontier-v2").is_dir());
        // Retired non-previous folders are cleaned, while the single `previous` model stays for
        // rollback when this build can still run it.
        if cfg!(feature = "omni") {
            assert!(!root.join("2026.11.18").exists());
            assert!(root.join("2026.11.18-omni").is_dir());
            assert!(root.join("previous").is_file());
        } else {
            assert!(root.join("2026.11.18").is_dir());
            assert!(!root.join("2026.11.18-omni").exists());
            assert!(root.join("previous").is_file());
        }

        // `remove` refuses removing active model, and deletes inactive ones cleanly.
        assert!(remove(&root, "2026.12.11-frontier-v2").is_err());
        let frontier_v3 = [published_model("2026.12.20-frontier-v3", Some("frontier"))];
        pull_updates_from(
            &root,
            &frontier_v3,
            &mut |file, part, _| Ok(std::fs::write(part, file.name.trim_end_matches(".bin"))?),
            &mut |_, _, _| {},
        )
        .unwrap();
        assert_eq!(current(&root).unwrap().0, "2026.12.20-frontier-v3");
        // Rollback between Frontier versions stays intact, and `remove` deletes old Frontier cleanly.
        assert!(root.join("previous").is_file());
        remove(&root, "2026.12.11-frontier-v2").unwrap();
        assert!(!root.join("2026.12.11-frontier-v2").exists());
        assert!(!root.join("previous").exists());

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn file_url_prefers_explicit_url_and_rejects_insecure_schemes() {
        let base = "https://github.com/TripleU613/3Yiddish/releases/download/model-latest";
        let hf = File {
            role: "transcribe".into(),
            name: "model.gguf".into(),
            url: Some(
                "https://huggingface.co/TripleU613/3Yiddish-Frontier-7B/resolve/main/model.gguf"
                    .into(),
            ),
            ..Default::default()
        };
        assert_eq!(
            file_url(base, &hf).unwrap(),
            "https://huggingface.co/TripleU613/3Yiddish-Frontier-7B/resolve/main/model.gguf"
        );

        let local_test = File {
            role: "transcribe".into(),
            name: "model.gguf".into(),
            url: Some("http://127.0.0.1:8000/model.gguf".into()),
            ..Default::default()
        };
        assert_eq!(
            file_url(base, &local_test).unwrap(),
            "http://127.0.0.1:8000/model.gguf"
        );

        let fallback = File {
            role: "vad".into(),
            name: "vad.bin".into(),
            url: None,
            ..Default::default()
        };
        assert_eq!(
            file_url(base, &fallback).unwrap(),
            format!("{base}/vad.bin")
        );

        for bad in ["http://example.com/model.gguf", "file:///etc/passwd"] {
            let f = File {
                role: "transcribe".into(),
                name: "model.gguf".into(),
                url: Some(bad.into()),
                ..Default::default()
            };
            assert!(file_url(base, &f).is_err(), "{bad} should be rejected");
        }
    }

    #[test]
    fn install_rejects_manifest_requiring_newer_app_version() {
        let root = std::env::temp_dir().join(format!("3y-minver-{}", uuid::Uuid::new_v4()));
        let mut manifest = published_model("2026.12.11-frontier-v2", Some("frontier"));
        manifest.min_app_version = Some("99.0.0".into());
        let err = install(
            &root,
            &[manifest],
            None,
            &mut |_, _, _| unreachable!("must fail before downloading"),
            &mut |_, _, _| {},
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("run `3yiddish update` first"),
            "{err}"
        );
    }

    #[test]
    fn frontier_variants_coexist_without_clobbering_and_roll_back() {
        let root =
            std::env::temp_dir().join(format!("3y-frontier-coexist-{}", uuid::Uuid::new_v4()));
        let catalog = [
            published_model("2026.12.11-frontier-v2", Some("frontier")),
            published_model("2026.12.15-frontier-v4", Some("frontier")),
            published_model("2026.12.13-frontier-v3", Some("frontier")),
            published_model("2026.11.18-whisper-turbo", None),
        ];
        let mut fake = |file: &File, part: &Path, _: &mut dyn FnMut(u64)| {
            Ok(std::fs::write(part, file.name.trim_end_matches(".bin"))?)
        };
        // Fresh `pull_updates_from` downloads ONLY all[0] (Frontier 7B), not v3/v4.
        let mut pulled = Vec::new();
        let active = pull_updates_from(
            &root,
            &catalog,
            &mut |file, part, _| {
                pulled.push(file.name.clone());
                Ok(std::fs::write(part, file.name.trim_end_matches(".bin"))?)
            },
            &mut |_, _, _| {},
        )
        .unwrap();
        assert_eq!(active, "2026.12.11-frontier-v2");
        assert_eq!(pulled, vec!["2026.12.11-frontier-v2.bin"]);
        assert!(
            !wanted_from(&root, &catalog),
            "having 7B must not mark v3 or v4 as wanted"
        );

        // Explicitly pull v3: keeps 7B on disk, does not pull v4, and keeps 7B active until activated.
        let pick_v3 = |m: &Manifest| m.version == "2026.12.13-frontier-v3";
        let still = install(
            &root,
            &catalog,
            Some(&pick_v3),
            &mut fake,
            &mut |_, _, _| {},
        )
        .unwrap();
        assert_eq!(still, "2026.12.11-frontier-v2");
        assert!(root.join("2026.12.11-frontier-v2").is_dir());
        assert!(root.join("2026.12.13-frontier-v3").is_dir());
        assert!(!root.join("2026.12.15-frontier-v4").exists());

        use_version(&root, "2026.12.13-frontier-v3").unwrap();
        assert_eq!(current(&root).unwrap().0, "2026.12.13-frontier-v3");

        // Explicitly pull v4 and activate it: all three Frontier variants coexist.
        let pick_v4 = |m: &Manifest| m.version == "2026.12.15-frontier-v4";
        install(
            &root,
            &catalog,
            Some(&pick_v4),
            &mut fake,
            &mut |_, _, _| {},
        )
        .unwrap();
        use_version(&root, "2026.12.15-frontier-v4").unwrap();
        assert_eq!(installed(&root).len(), 3);
        assert_eq!(current(&root).unwrap().0, "2026.12.15-frontier-v4");

        // Rollback swaps back to v3 without deleting 7B or v4.
        assert_eq!(rollback(&root).unwrap(), "2026.12.13-frontier-v3");
        assert_eq!(installed(&root).len(), 3);
        assert_eq!(current(&root).unwrap().0, "2026.12.13-frontier-v3");

        // Repairing with `pull_updates_from` does not clobber explicit active choice.
        std::fs::remove_file(root.join("2026.12.11-frontier-v2/2026.12.11-frontier-v2.bin"))
            .unwrap();
        assert!(wanted_from(&root, &catalog));
        let active = pull_updates_from(&root, &catalog, &mut fake, &mut |_, _, _| {}).unwrap();
        assert_eq!(active, "2026.12.13-frontier-v3");
        assert!(
            root.join("2026.12.11-frontier-v2/2026.12.11-frontier-v2.bin")
                .is_file()
        );

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn published_latest_json_is_backward_compatible_with_v096() {
        // Verbatim v0.9.6 Manifest & engine-keyed candidate selection logic.
        #[derive(Clone, Deserialize)]
        struct V096File {
            name: String,
            size: u64,
        }
        #[derive(Clone, Deserialize)]
        struct V096Manifest {
            version: String,
            files: Vec<V096File>,
            #[serde(default)]
            engine: Option<String>,
            #[serde(default)]
            also: Vec<String>,
        }
        fn v096_complete(root: &Path, m: &V096Manifest) -> bool {
            let dir = root.join(&m.version);
            dir.join("model.json").is_file()
                && m.files
                    .iter()
                    .all(|f| std::fs::metadata(dir.join(&f.name)).is_ok_and(|x| x.len() == f.size))
        }
        fn v096_update_candidates<'a>(
            have: &[Option<String>],
            all: &'a [V096Manifest],
        ) -> Vec<&'a V096Manifest> {
            let main_ver = all.first().map(|m| m.version.as_str());
            let any = all.iter().any(|p| have.contains(&p.engine));
            all.iter()
                .filter(|m| {
                    let is_main = Some(m.version.as_str()) == main_ver;
                    if have.is_empty() || !any {
                        is_main
                    } else {
                        have.contains(&m.engine)
                    }
                })
                .collect()
        }

        let main: V096Manifest =
            serde_json::from_str(include_str!("../models/latest.json")).unwrap();
        assert_eq!(main.version, "2026.12.11-frontier-v2");
        assert_eq!(main.engine.as_deref(), Some("frontier"));
        assert!(
            main.also.is_empty(),
            "v0.9.6 must not see v3/v4 in `also` or it will auto-download all Frontier models"
        );
        let all = [main];

        // 1. Fresh v0.9.6 install wants only Frontier 7B v2.
        let fresh = v096_update_candidates(&[], &all);
        assert_eq!(fresh.len(), 1);
        assert_eq!(fresh[0].version, "2026.12.11-frontier-v2");

        // 2. Existing v0.9.6 client with Frontier 7B v2 installed stays on 7B v2 only.
        let has_7b = v096_update_candidates(&[Some("frontier".into())], &all);
        assert_eq!(has_7b.len(), 1);
        assert_eq!(has_7b[0].version, "2026.12.11-frontier-v2");

        // 3. Existing v0.9.6 client with retired Whisper + Omnilingual migrates to 7B v2.
        let retired = v096_update_candidates(&[None, Some("omnilingual".into())], &all);
        assert_eq!(retired.len(), 1);
        assert_eq!(retired[0].version, "2026.12.11-frontier-v2");

        // 4. Smoke-check v0.9.6 completeness against an empty temp dir.
        let tmp = std::env::temp_dir().join(format!("3y-v096-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        assert!(!v096_complete(&tmp, &all[0]));
        std::fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn bundled_latest_json_and_expand_manifest_precedence() {
        let all = bundled_catalog();
        let versions: Vec<&str> = all.iter().map(|m| m.version.as_str()).collect();
        assert_eq!(
            versions,
            vec![
                "2026.12.11-frontier-v2",
                "2026.12.15-frontier-v4",
                "2026.12.13-frontier-v3",
                "2026.11.18-whisper-turbo",
                "2026.11.18-omni",
            ]
        );
        assert!(all[1].exclude_platforms.iter().any(|p| p == "android"));
        assert!(all[2].exclude_platforms.iter().any(|p| p == "android"));
        for m in &all {
            for f in &m.files {
                assert_eq!(f.sha256.len(), 64, "bad sha256 for {}", f.name);
                if f.role != "vad" {
                    let url = f
                        .url
                        .as_deref()
                        .expect("model weights must use direct HF URL");
                    assert!(
                        url.starts_with("https://huggingface.co/TripleU613/"),
                        "{url}"
                    );
                }
            }
        }
        // Explicit `catalog: Some([])` overrides bundled fallback.
        let mut explicit_empty = published_model("only-1", Some("frontier"));
        explicit_empty.catalog = Some(vec![]);
        assert_eq!(expand_manifest(explicit_empty, &[], true).len(), 1);

        // `catalog: None` falls back to bundled when not overridden, stays `[main]` when overridden.
        let legacy = published_model("2026.12.11-frontier-v2", Some("frontier"));
        assert_eq!(expand_manifest(legacy.clone(), &[], false).len(), 1);
        assert_eq!(expand_manifest(legacy, &[], true).len(), 5);
    }
}
