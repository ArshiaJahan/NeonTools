//! Latest-release lookup and installer download from public GitHub repos (no sign-in).

use serde::Serialize;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

const UA: &str = "NeonTools/1.0 (+https://github.com/ArshiaJahan/NeonTools)";

#[derive(Serialize, Clone, Debug)]
pub struct Release {
    pub tag: String,
    pub version: String,
    pub asset: String,
    pub asset_id: u64,
    pub size: u64,
    pub url: String,
    /// Unix seconds the installer was uploaded (a rebuilt release keeps its tag but gets a new upload).
    pub uploaded: u64,
    pub digest: Option<String>,
    pub page: String,
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(10)).timeout_read(Duration::from_secs(30)).user_agent(UA).build()
}

pub fn latest(repo: &str) -> Result<Release, String> {
    let api = std::env::var("NEONTOOLS_API").unwrap_or_else(|_| "https://api.github.com".into());
    let url = format!("{api}/repos/{repo}/releases/latest");
    let resp = agent().get(&url).set("Accept", "application/vnd.github+json").call().map_err(|e| match e {
        ureq::Error::Status(403, _) | ureq::Error::Status(429, _) => "GitHub rate limit reached, try again in a few minutes".to_string(),
        ureq::Error::Status(404, _) => "no release published yet".to_string(),
        ureq::Error::Status(c, _) => format!("GitHub answered {c}"),
        ureq::Error::Transport(t) => format!("can't reach GitHub ({})", t.kind()),
    })?;
    let v: serde_json::Value = resp.into_json().map_err(|e| e.to_string())?;
    let tag = v["tag_name"].as_str().unwrap_or_default().to_string();
    let assets = v["assets"].as_array().cloned().unwrap_or_default();
    // A release carries both platforms' artefacts side by side: take the one for this OS.
    #[cfg(target_os = "macos")]
    let (want, missing) = (".dmg", "this release has no macOS disk image");
    #[cfg(not(target_os = "macos"))]
    let (want, missing) = ("_x64-setup.exe", "this release has no Windows installer");
    let a = assets.iter().find(|a| a["name"].as_str().is_some_and(|n| n.ends_with(want))).ok_or(missing)?;
    Ok(Release {
        version: tag.trim_start_matches('v').to_string(),
        tag,
        asset: a["name"].as_str().unwrap_or_default().to_string(),
        asset_id: a["id"].as_u64().unwrap_or(0),
        size: a["size"].as_u64().unwrap_or(0),
        url: a["browser_download_url"].as_str().unwrap_or_default().to_string(),
        uploaded: a["updated_at"].as_str().and_then(parse_time).unwrap_or(0),
        digest: a["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).map(|d| d.to_lowercase()),
        page: v["html_url"].as_str().unwrap_or_default().to_string(),
    })
}

/// Download `rel` to `dest`, reporting (bytes so far, total) about 10 times a second, and check
/// the size and (when GitHub provides it) the SHA-256.
pub fn download(rel: &Release, dest: &Path, mut progress: impl FnMut(u64, u64)) -> Result<(), String> {
    let resp = agent().get(&rel.url).call().map_err(|e| format!("download failed: {e}"))?;
    let total = resp.header("Content-Length").and_then(|s| s.parse().ok()).unwrap_or(rel.size);
    let mut r = resp.into_reader();
    let tmp = dest.with_extension("part");
    let mut f = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut got = 0u64;
    let mut last = Instant::now();
    loop {
        let n = r.read(&mut buf).map_err(|e| format!("download interrupted: {e}"))?;
        if n == 0 {
            break;
        }
        f.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        hash.update(&buf[..n]);
        got += n as u64;
        if last.elapsed() > Duration::from_millis(100) {
            progress(got, total);
            last = Instant::now();
        }
    }
    drop(f);
    progress(got, total);
    if rel.size > 0 && got != rel.size {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("download incomplete ({got} of {} bytes)", rel.size));
    }
    if let Some(want) = &rel.digest {
        let have = hash.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>();
        if &have != want {
            let _ = std::fs::remove_file(&tmp);
            return Err("download is corrupted (checksum mismatch)".into());
        }
    }
    let _ = std::fs::remove_file(dest);
    std::fs::rename(&tmp, dest).map_err(|e| e.to_string())
}

/// "2026-12-14T19:23:36Z" -> unix seconds.
pub fn parse_time(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() < 19 {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, m, d, hh, mm, ss) = (n(0..4)?, n(5..7)?, n(8..10)?, n(11..13)?, n(14..16)?, n(17..19)?);
    // days from civil (Howard Hinnant)
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some((days * 86400 + hh * 3600 + mm * 60 + ss) as u64)
}

#[cfg(test)]
mod tests {
    #[test]
    fn time() {
        assert_eq!(super::parse_time("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(super::parse_time("2026-12-14T19:23:36Z"), Some(1797276216));
        assert_eq!(super::parse_time("bad"), None);
    }
}
