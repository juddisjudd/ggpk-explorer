use std::fs;
use std::path::{Path, PathBuf};
use std::io::Write;
use std::time::Duration;
use reqwest::blocking::Client;
use std::error::Error;
use crate::settings::Game;

const ATTEMPTS: u32 = 3;

#[derive(Clone)]
pub struct CdnBundleLoader {
    cache_dir: PathBuf,
    client: Client,
    patch_ver: String,
    game: Game,
}

impl CdnBundleLoader {
    pub fn new(cache_root: &Path, patch_ver: Option<&str>, game: Game) -> Self {
        let cache_dir = cache_root.join("Bundles2");
        if !cache_dir.exists() {
            let _ = fs::create_dir_all(&cache_dir);
        }
        // reqwest's default 30 s limit covers the whole body, and the PoE2 index alone is over 100 MB.
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .timeout(Duration::from_secs(600))
            .build()
            .unwrap_or_else(|_| Client::new());
        CdnBundleLoader {
            cache_dir,
            client,
            patch_ver: patch_ver.unwrap_or("4.5.1.1.4").to_string(),
            game,
        }
    }

    pub fn patch_version(&self) -> &str {
        &self.patch_ver
    }

    pub fn fetch_bundle(&self, bundle_name: &str) -> Result<Vec<u8>, Box<dyn Error>> {
        // The index names bundles without their file extension; the CDN serves them with it.
        let bundle_name = if bundle_name.ends_with(".bundle.bin") || bundle_name.ends_with(".index.bin") {
            bundle_name.to_string()
        } else {
            format!("{}.bundle.bin", bundle_name)
        };

        // 1. Check Local Cache. Keyed by patch version: the same bundle name holds
        // different content in every patch.
        let safe_name = bundle_name.replace("/", "@");
        let cache_dir = self.cache_dir.join(&self.patch_ver);
        let cache_path = cache_dir.join(&safe_name);

        if cache_path.exists() {
            let data = fs::read(&cache_path)?;
            return Ok(data);
        }

        // 2. Download from CDN.
        let url = format!("https://{}/{}/Bundles2/{}", self.host(), self.patch_ver, bundle_name);

        let data = self.download(&url)?;

        // 3. Save to Cache atomically so concurrent or interrupted downloads cannot corrupt it.
        let _ = fs::create_dir_all(&cache_dir);
        static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp_path = cache_dir.join(format!("{}.tmp.{}.{}", safe_name, std::process::id(), seq));
        if let Ok(mut f) = fs::File::create(&tmp_path) {
            if f.write_all(&data).is_ok() && f.sync_data().is_ok() {
                drop(f);
                if fs::rename(&tmp_path, &cache_path).is_err() {
                    let _ = fs::remove_file(&tmp_path);
                }
            } else {
                drop(f);
                let _ = fs::remove_file(&tmp_path);
            }
        }
        
        Ok(data)
    }

    fn host(&self) -> &'static str {
        host(self.game)
    }

    /// This patch's game client, which sits at the patch root. Not cached: it is about 80 MB and read once.
    pub fn fetch_client(&self) -> Result<Vec<u8>, Box<dyn Error>> {
        self.download(&format!("https://{}/{}/PathOfExile.exe", self.host(), self.patch_ver))
    }

    fn download(&self, url: &str) -> Result<Vec<u8>, Box<dyn Error>> {
        let mut last = String::new();
        for attempt in 1..=ATTEMPTS {
            println!("[CDN] Downloading: {}", url);
            match self.client.get(url).send() {
                Ok(resp) if resp.status().as_u16() == 404 => {
                    return Err(format!(
                        "CDN 404 Not Found: {} — patch version '{}' may be incorrect or the bundle doesn't exist on CDN",
                        url, self.patch_ver
                    ).into());
                }
                Ok(resp) if !resp.status().is_success() => {
                    last = format!("CDN Request Failed: {} ({}) — using patch version '{}'", url, resp.status(), self.patch_ver);
                }
                Ok(resp) => match resp.bytes() {
                    Ok(bytes) => return Ok(bytes.to_vec()),
                    Err(e) => last = format!("{}: {}", url, describe(&e)),
                },
                Err(e) => last = format!("{}: {}", url, describe(&e)),
            }
            if attempt < ATTEMPTS {
                println!("[CDN] Attempt {} failed ({}); trying again", attempt, last);
            }
        }
        Err(last.into())
    }

    pub fn set_patch_version(&mut self, ver: &str) {
        self.patch_ver = ver.to_string();
    }

    /// The bundle index for this patch, so an export can run with no install
    /// on disk. The index is itself a bundle and arrives compressed.
    pub fn fetch_index(&self) -> Result<crate::bundles::index::Index, Box<dyn Error>> {
        let raw = self.fetch_bundle("_.index.bin")?;
        let mut cursor = std::io::Cursor::new(raw);
        let bundle = crate::bundles::bundle::Bundle::read_header(&mut cursor)?;
        let decompressed = bundle.decompress(&mut cursor)?;
        Ok(crate::bundles::index::Index::read(&decompressed)?)
    }
}

/// The host each game's patches are served from; the patch servers name the same one (`patch_server::live`).
pub fn host(game: Game) -> &'static str {
    match game {
        Game::Poe2 => "patch-poe2.poecdn.com",
        Game::Poe1 => "patch.poecdn.com",
    }
}

/// reqwest hides the cause (a timeout, a reset) behind "error decoding response body".
fn describe(e: &reqwest::Error) -> String {
    let mut text = e.to_string();
    let mut source = e.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}
