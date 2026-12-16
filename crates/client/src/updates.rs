//! Native app releases contain both clients. Never update the companion in isolation.
use anyhow::{Context, Result, bail, ensure};
use reqwest::Client;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{io::Write, time::Duration};

pub const REPO: &str = "TripleU613/3Yiddish";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_PACKAGE: u64 = 512 * 1024 * 1024;

fn version(raw: &str) -> Option<[u64; 3]> {
    let parts: Vec<_> = raw.split('.').collect();
    if parts.len() != 3
        || parts
            .iter()
            .any(|s| s.is_empty() || !s.bytes().all(|c| c.is_ascii_digit()))
    {
        return None;
    }
    Some([
        parts[0].parse().ok()?,
        parts[1].parse().ok()?,
        parts[2].parse().ok()?,
    ])
}

const ANDROID_UNIVERSAL: &str = "3yiddish-app-android.apk";

pub fn asset(os: &str, arch: &str) -> Result<String> {
    let ext = match (os, arch) {
        ("android", "aarch64") => return Ok("3yiddish-app-android-arm64-v8a.apk".into()),
        ("android", "x86_64") => return Ok("3yiddish-app-android-x86_64.apk".into()),
        ("linux", "x86_64" | "aarch64") => "AppImage",
        ("windows", "x86_64" | "aarch64") => "msi",
        ("macos", "x86_64" | "aarch64") => "pkg",
        _ => bail!("No supported app package for this device"),
    };
    Ok(format!("3yiddish-app-{os}-{arch}.{ext}"))
}

fn candidates(os: &str, arch: &str) -> Result<Vec<String>> {
    let primary = asset(os, arch)?;
    if os == "android" {
        Ok(vec![primary, ANDROID_UNIVERSAL.into()])
    } else {
        Ok(vec![primary])
    }
}

#[derive(Clone)]
pub struct Package {
    version: String,
    name: String,
    size: u64,
    digest: String,
}

pub enum Check {
    Unpublished,
    Current,
    Available(Package),
}
impl Check {
    pub fn message(&self) -> String {
        match self {
            Self::Unpublished => "No app package is listed for this device yet.".into(),
            Self::Current => format!("3Yiddish {APP_VERSION} is up to date."),
            Self::Available(p) => format!(
                "3Yiddish {} is available · {:.1} MiB\n{}",
                p.version,
                p.size as f64 / 1048576.,
                p.name
            ),
        }
    }
}

fn select(releases: &Value, names: &[&str]) -> Result<Check> {
    let mut best = None;
    for entry in releases.as_array().context("Invalid release list")? {
        if entry["draft"] != false || entry["prerelease"] != false {
            continue;
        }
        let Some(tag) = entry["tag_name"]
            .as_str()
            .and_then(|v| v.strip_prefix('v'))
        else {
            continue;
        };
        let Some(number) = version(tag) else { continue };
        let Some((matched, file)) = entry["assets"].as_array().and_then(|files| {
            names.iter().find_map(|name| {
                files
                    .iter()
                    .find(|f| f["name"] == *name && f["state"] == "uploaded")
                    .map(|f| (*name, f))
            })
        }) else {
            continue;
        };
        if best.as_ref().is_none_or(|(v, _, _, _)| number > *v) {
            best = Some((number, tag, matched, file));
        }
    }
    let Some((number, tag, name, file)) = best else {
        return Ok(Check::Unpublished);
    };
    if number <= version(APP_VERSION).context("Invalid current app version")? {
        return Ok(Check::Current);
    }
    let digest = file["digest"]
        .as_str()
        .and_then(|s| s.strip_prefix("sha256:"))
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .context("No valid SHA-256 digest for this app release")?;
    let size = file["size"]
        .as_u64()
        .filter(|n| (1..=MAX_PACKAGE).contains(n))
        .context("Invalid app package size")?;
    Ok(Check::Available(Package {
        version: tag.into(),
        name: name.into(),
        size,
        digest: digest.into(),
    }))
}

fn client() -> Result<Client> {
    Ok(Client::builder()
        .https_only(true)
        .user_agent(format!("3Yiddish-app/{APP_VERSION}"))
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(600))
        .build()?)
}

pub async fn check() -> Result<Check> {
    let names = candidates(std::env::consts::OS, std::env::consts::ARCH)?;
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let response = client()?
        .get(format!(
            "https://api.github.com/repos/{REPO}/releases?per_page=100"
        ))
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .context("Cannot reach GitHub Releases")?;
    ensure!(
        response.status().is_success(),
        "Cannot read public releases ({})",
        response.status()
    );
    let list = response
        .json()
        .await
        .context("Cannot read release metadata")?;
    select(&list, &refs)
}

impl Package {
    pub fn filename(&self) -> &str {
        &self.name
    }

    fn verify(&self, written: u64, hash: Sha256) -> Result<()> {
        let digest: String = hash.finalize().iter().map(|v| format!("{v:02x}")).collect();
        ensure!(
            written == self.size && self.digest.eq_ignore_ascii_case(&digest),
            "App update failed verification. Discarding download."
        );
        Ok(())
    }

    /// The destination must be temporary. Publish only after this call succeeds.
    pub async fn download(&self, output: &mut std::fs::File, progress: impl Fn(u8)) -> Result<()> {
        let mut response = client()?
            .get(format!(
                "https://github.com/{REPO}/releases/download/v{}/{}",
                self.version, self.name
            ))
            .send()
            .await
            .map_err(|e| e.without_url())?;
        ensure!(
            response.status() == reqwest::StatusCode::OK,
            "App package unavailable"
        );
        let mut written = 0;
        let mut hash = Sha256::new();
        while let Some(chunk) = response.chunk().await.map_err(|e| e.without_url())? {
            written += chunk.len() as u64;
            ensure!(
                written <= self.size,
                "App package exceeds its published size"
            );
            hash.update(&chunk);
            output.write_all(&chunk)?;
            progress((written * 100 / self.size) as u8);
        }
        self.verify(written, hash)?;
        output.sync_all()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn package_selection_and_integrity() {
        let name = asset("android", "aarch64").unwrap();
        assert_eq!(name, "3yiddish-app-android-arm64-v8a.apk");
        assert_eq!(
            asset("android", "x86_64").unwrap(),
            "3yiddish-app-android-x86_64.apk"
        );
        let android = candidates("android", "aarch64").unwrap();
        let android_refs: Vec<&str> = android.iter().map(String::as_str).collect();
        assert_eq!(android_refs, [name.as_str(), ANDROID_UNIVERSAL]);
        let digest = "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let mut entry = json!({"tag_name":"v9.10.0","draft":false,"prerelease":false,
            "assets":[{"name":ANDROID_UNIVERSAL,"state":"uploaded","size":3,"digest":digest},{"name":name,"state":"uploaded","size":3,"digest":digest}]});
        let mut older = entry.clone();
        older["tag_name"] = json!("v9.9.0");
        let Check::Available(p) = select(&json!([older, entry]), &android_refs).unwrap() else {
            panic!("expected per-ABI update")
        };
        assert_eq!(p.version, "9.10.0");
        assert_eq!(p.name, name);
        let universal_only = json!({"tag_name":"v9.11.0","draft":false,"prerelease":false,
            "assets":[{"name":ANDROID_UNIVERSAL,"state":"uploaded","size":3,"digest":digest}]});
        let Check::Available(fallback) =
            select(&json!([entry, universal_only]), &android_refs).unwrap()
        else {
            panic!("expected universal fallback")
        };
        assert_eq!(fallback.version, "9.11.0");
        assert_eq!(fallback.name, ANDROID_UNIVERSAL);
        p.verify(3, Sha256::new().chain_update(b"abc")).unwrap();
        assert!(p.verify(3, Sha256::new().chain_update(b"abd")).is_err());
        assert!(p.verify(2, Sha256::new().chain_update(b"abc")).is_err());
        let linux = asset("linux", "x86_64").unwrap();
        assert!(matches!(
            select(&json!([entry]), &[linux.as_str()]).unwrap(),
            Check::Unpublished
        ));
        entry["assets"][1]["digest"] = Value::Null;
        assert!(select(&json!([entry]), &android_refs).is_err());
        for tag in ["app-v99.0.0", "v1.0.0-beta", "v2/3.0.0", "1.0.0"] {
            entry["tag_name"] = json!(tag);
            assert!(matches!(
                select(&json!([entry]), &android_refs).unwrap(),
                Check::Unpublished
            ));
        }
    }
}
