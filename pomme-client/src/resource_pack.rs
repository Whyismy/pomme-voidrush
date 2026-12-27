use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

pub const CURRENT_PACK_FORMAT: u32 = 84;

/// What loading a resource pack is doing ([`PackProgress`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackStage {
    Downloading,
    Unpacking,
    /// Its assets are being rebuilt.
    Loading,
}

/// How far a resource pack's loading has got, shared with the thread that
/// downloads it, for the bar the game shows meanwhile.
#[derive(Default)]
pub struct PackProgress {
    downloaded: AtomicU64,
    /// The download's size, 0 while the server hasn't said.
    total: AtomicU64,
    stage: AtomicU8,
}

impl PackProgress {
    /// One already on disk, whose assets are being rebuilt.
    pub fn loading() -> Self {
        let progress = Self::default();
        progress.set_stage(PackStage::Loading);
        progress
    }

    pub fn stage(&self) -> PackStage {
        match self.stage.load(Ordering::Relaxed) {
            0 => PackStage::Downloading,
            1 => PackStage::Unpacking,
            _ => PackStage::Loading,
        }
    }

    pub fn set_stage(&self, stage: PackStage) {
        self.stage.store(stage as u8, Ordering::Relaxed);
    }

    /// The whole of it as one share, 0 to 1: the download takes the first
    /// six tenths by its bytes, unpacking the next, and the assets'
    /// rebuilding (`loading`, itself 0 to 1) the last three.
    pub fn fraction(&self, loading: f32) -> f32 {
        match self.stage() {
            PackStage::Downloading => {
                let total = self.total.load(Ordering::Relaxed);
                if total == 0 {
                    return 0.0;
                }
                let done = self.downloaded.load(Ordering::Relaxed) as f32 / total as f32;
                0.6 * done.clamp(0.0, 1.0)
            }
            PackStage::Unpacking => 0.65,
            PackStage::Loading => 0.7 + 0.3 * loading.clamp(0.0, 1.0),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PackCompat {
    Compatible,
    TooOld,
    TooNew,
}

#[derive(Clone)]
pub struct PackInfo {
    pub name: String,
    pub description: String,
    pub compat: PackCompat,
    pub source: PackSource,
    pub enabled: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub enum PackSource {
    Server,
    Local,
}

#[derive(Clone)]
struct ActivePack {
    id: String,
    source: PackSource,
    dir: PathBuf,
    info: PackInfo,
}

/// Cloned to rebuild a pack stack's assets off the render thread.
#[derive(Clone)]
pub struct ResourcePackManager {
    packs_dir: PathBuf,
    server_cache_dir: PathBuf,
    active_packs: Vec<ActivePack>,
    available_local: Vec<PackInfo>,
}

impl ResourcePackManager {
    pub fn new(instance_dir: &Path) -> Self {
        let packs_dir = instance_dir.join("resourcepacks");
        let server_cache_dir = packs_dir.join(".server_cache");
        let _ = std::fs::create_dir_all(&packs_dir);
        let _ = std::fs::create_dir_all(&server_cache_dir);
        let mut mgr = Self {
            packs_dir,
            server_cache_dir,
            active_packs: Vec::new(),
            available_local: Vec::new(),
        };
        mgr.scan_local_packs();
        mgr
    }

    pub fn resolve_asset(&self, asset_key: &str) -> Option<PathBuf> {
        if !crate::assets::valid_asset_key(asset_key) {
            return None;
        }
        for pack in self.active_packs.iter().rev() {
            let path = pack.dir.join("assets").join(asset_key);
            if path.exists() {
                return Some(path);
            }
        }
        None
    }

    /// Active pack roots in low-to-high priority order, matching the order in
    /// which stacked resources are registered by Vanilla.
    pub fn active_pack_dirs(&self) -> impl Iterator<Item = &Path> {
        self.active_packs.iter().map(|pack| pack.dir.as_path())
    }

    /// Resolve a resource-pack asset together with the metadata sidecar that
    /// vanilla would expose for that resource. Metadata may come from the same
    /// pack or a higher-priority pack, but never from below the pack that
    /// supplied the resource itself.
    pub fn resolve_asset_with_metadata(
        &self,
        asset_key: &str,
    ) -> Option<(PathBuf, Option<PathBuf>)> {
        let metadata_key = format!("{asset_key}.mcmeta");
        for (source_index, pack) in self.active_packs.iter().enumerate().rev() {
            let path = pack.dir.join("assets").join(asset_key);
            if !path.exists() {
                continue;
            }
            let metadata = self.active_packs[source_index..]
                .iter()
                .rev()
                .map(|candidate| candidate.dir.join("assets").join(&metadata_key))
                .find(|candidate| candidate.exists());
            return Some((path, metadata));
        }
        None
    }

    pub fn download_server_pack(
        server_cache_dir: &Path,
        url: &str,
        hash: &str,
        progress: &PackProgress,
    ) -> Result<PathBuf, PackError> {
        use std::io::Read;
        // `DownloadedPackSource.tryParseSha1Hash`: anything but a SHA-1 is no
        // hash, and a pack without one is fetched every time.
        let hash = pack_hash(hash);
        if let Some(hash) = &hash {
            let dir = server_cache_dir.join(hash);
            if dir.is_dir() {
                return has_pack_meta(dir);
            }
        }
        let too_big = || PackError::Download("larger than 250 MiB".into());
        progress.set_stage(PackStage::Downloading);
        let mut response = crate::net::http::blocking_builder()
            .build()
            .and_then(|client| client.get(url).send())
            .and_then(reqwest::blocking::Response::error_for_status)
            .map_err(|e| PackError::Download(e.to_string()))?;
        let total = response.content_length().unwrap_or(0);
        if total > MAX_SERVER_PACK_BYTES {
            return Err(too_big());
        }
        progress.downloaded.store(0, Ordering::Relaxed);
        progress.total.store(total, Ordering::Relaxed);
        // Read a piece at a time, so the bar can follow it.
        let mut data = Vec::with_capacity(total as usize);
        let mut piece = vec![0_u8; 64 << 10];
        loop {
            let read = response
                .read(&mut piece)
                .map_err(|e| PackError::Download(e.to_string()))?;
            if read == 0 {
                break;
            }
            data.extend_from_slice(&piece[..read]);
            if data.len() as u64 > MAX_SERVER_PACK_BYTES {
                return Err(too_big());
            }
            progress
                .downloaded
                .fetch_add(read as u64, Ordering::Relaxed);
        }
        tracing::info!("Downloaded {} bytes", data.len());
        progress.set_stage(PackStage::Unpacking);
        let actual = sha1_smol::Sha1::from(&data).digest().to_string();
        if let Some(expected) = hash
            && actual != expected
        {
            tracing::error!("Hash mismatch: expected {expected}, got {actual}");
            return Err(PackError::HashMismatch);
        }
        let dir = server_cache_dir.join(actual);
        if !dir.is_dir()
            && let Err(e) = extract_zip(&data, &dir)
        {
            // Half a pack isn't one to find here the next time.
            let _ = std::fs::remove_dir_all(&dir);
            return Err(e);
        }
        has_pack_meta(dir)
    }

    /// Makes `packs`, lowest first, the server's active ones, above the
    /// player's own.
    pub fn set_server_packs(&mut self, packs: &[(uuid::Uuid, PathBuf)]) {
        self.active_packs.retain(|p| p.source != PackSource::Server);
        for (id, dir) in packs {
            let name = dir.file_name().unwrap_or_default().to_string_lossy();
            let info = parse_pack_meta_dir(dir, &name);
            self.active_packs.push(ActivePack {
                id: id.to_string(),
                source: PackSource::Server,
                dir: dir.clone(),
                info: PackInfo {
                    enabled: true,
                    source: PackSource::Server,
                    ..info
                },
            });
            tracing::info!("Applied server resource pack {id} ({name})");
        }
    }

    /// Activates the pack unpacked under `hash` in the cache.
    #[cfg(test)]
    pub fn apply_server_pack(&mut self, id: uuid::Uuid, hash: &str) {
        let mut packs: Vec<_> = self
            .active_packs
            .iter()
            .filter(|p| p.source == PackSource::Server && p.id != id.to_string())
            .map(|p| (p.id.parse().expect("a pack id"), p.dir.clone()))
            .collect();
        packs.push((id, self.server_cache_dir.join(hash)));
        self.set_server_packs(&packs);
    }

    pub fn clear_server_packs(&mut self) -> bool {
        let before = self.active_packs.len();
        self.active_packs.retain(|p| p.source != PackSource::Server);
        let removed = self.active_packs.len() != before;
        if removed {
            tracing::info!("Cleared all server resource packs");
        }
        removed
    }

    pub fn scan_local_packs(&mut self) {
        self.available_local.clear();
        let entries = match std::fs::read_dir(&self.packs_dir) {
            Ok(e) => e,
            Err(_) => return,
        };

        for entry in entries.flatten() {
            let path = entry.path();
            if path == self.server_cache_dir {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();

            if path.is_dir() {
                if path.join("pack.mcmeta").exists() {
                    let already_active = self
                        .active_packs
                        .iter()
                        .any(|p| p.source == PackSource::Local && p.dir == path);
                    let mut info = parse_pack_meta_dir(&path, &name);
                    info.enabled = already_active;
                    info.source = PackSource::Local;
                    self.available_local.push(info);
                }
            } else if path.extension().is_some_and(|e| e == "zip")
                && let Some(mut info) = parse_pack_meta_zip(&path, &name)
            {
                let already_active = self
                    .active_packs
                    .iter()
                    .any(|p| p.source == PackSource::Local && p.id == name);
                info.enabled = already_active;
                info.source = PackSource::Local;
                self.available_local.push(info);
            }
        }
    }

    pub fn enable_local_pack(&mut self, name: &str) {
        let path = self.packs_dir.join(name);
        if path.is_dir() && path.join("pack.mcmeta").exists() {
            self.active_packs.retain(|p| p.id != name);
            let info = parse_pack_meta_dir(&path, name);
            self.active_packs.push(ActivePack {
                id: name.to_owned(),
                source: PackSource::Local,
                dir: path,
                info: PackInfo {
                    enabled: true,
                    source: PackSource::Local,
                    ..info
                },
            });
            tracing::info!("Enabled local resource pack: {name}");
        } else if path.extension().is_some_and(|e| e == "zip")
            && let Ok(data) = std::fs::read(&path)
        {
            let extract_dir = self.server_cache_dir.join(format!("_local_{name}"));
            if let Err(e) = extract_zip(&data, &extract_dir) {
                tracing::error!("Failed to extract zip pack {name}: {e}");
                return;
            }
            let info = parse_pack_meta_dir(&extract_dir, name);
            self.active_packs.retain(|p| p.id != name);
            self.active_packs.push(ActivePack {
                id: name.to_owned(),
                source: PackSource::Local,
                dir: extract_dir,
                info: PackInfo {
                    enabled: true,
                    source: PackSource::Local,
                    ..info
                },
            });
            tracing::info!("Enabled local resource pack: {name}");
        }
        self.scan_local_packs();
    }

    pub fn disable_local_pack(&mut self, name: &str) {
        self.active_packs
            .retain(|p| !(p.id == name && p.source == PackSource::Local));
        tracing::info!("Disabled local resource pack: {name}");
        self.scan_local_packs();
    }

    pub fn active_pack_info(&self) -> Vec<PackInfo> {
        self.active_packs.iter().map(|p| p.info.clone()).collect()
    }

    pub fn available_local_packs(&self) -> &[PackInfo] {
        &self.available_local
    }

    pub fn server_cache_dir(&self) -> &Path {
        &self.server_cache_dir
    }
}

#[derive(Debug)]
pub enum PackError {
    Download(String),
    HashMismatch,
    Extract(String),
}

impl std::fmt::Display for PackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Download(e) => write!(f, "download failed: {e}"),
            Self::HashMismatch => write!(f, "SHA-1 hash mismatch"),
            Self::Extract(e) => write!(f, "extraction failed: {e}"),
        }
    }
}

/// `DownloadedPackSource`'s limit on a server's pack.
const MAX_SERVER_PACK_BYTES: u64 = 250 << 20;

/// The SHA-1 a server gave for its pack, if that is what it is.
fn pack_hash(hash: &str) -> Option<String> {
    (hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| hash.to_ascii_lowercase())
}

/// `Pack.readPackMetadata`: a zip without a `pack.mcmeta` is no pack.
fn has_pack_meta(dir: PathBuf) -> Result<PathBuf, PackError> {
    if dir.join("pack.mcmeta").is_file() {
        Ok(dir)
    } else {
        Err(PackError::Extract("it has no pack.mcmeta".into()))
    }
}

fn parse_meta_value(v: &serde_json::Value, fallback: &str) -> (String, String, PackCompat) {
    let pack = v.get("pack");

    let description = pack
        .and_then(|p| p.get("description"))
        .and_then(|d| d.as_str())
        .unwrap_or(fallback)
        .to_owned();

    let name = pack
        .and_then(|p| p.get("name"))
        .and_then(|n| n.as_str())
        .unwrap_or(fallback)
        .to_owned();

    let compat = pack
        .map(|p| {
            let (min, max) = parse_format_range(p);
            if CURRENT_PACK_FORMAT < min {
                PackCompat::TooNew
            } else if CURRENT_PACK_FORMAT > max {
                PackCompat::TooOld
            } else {
                PackCompat::Compatible
            }
        })
        .unwrap_or(PackCompat::Compatible);

    (name, description, compat)
}

fn parse_pack_meta_dir(dir: &Path, fallback_name: &str) -> PackInfo {
    let meta_path = dir.join("pack.mcmeta");
    let Some(v) = std::fs::read_to_string(&meta_path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
    else {
        return PackInfo {
            name: fallback_name.to_owned(),
            description: fallback_name.to_owned(),
            compat: PackCompat::Compatible,
            source: PackSource::Local,
            enabled: false,
        };
    };

    let (name, description, compat) = parse_meta_value(&v, fallback_name);
    PackInfo {
        name,
        description,
        compat,
        source: PackSource::Local,
        enabled: false,
    }
}

fn parse_pack_meta_zip(path: &Path, fallback_name: &str) -> Option<PackInfo> {
    let data = std::fs::read(path).ok()?;
    let cursor = std::io::Cursor::new(data);
    let mut archive = zip::ZipArchive::new(cursor).ok()?;
    let mut mcmeta = archive.by_name("pack.mcmeta").ok()?;
    let mut contents = String::new();
    std::io::Read::read_to_string(&mut mcmeta, &mut contents).ok()?;
    let v: serde_json::Value = serde_json::from_str(&contents).ok()?;

    let (name, description, compat) = parse_meta_value(&v, fallback_name);
    Some(PackInfo {
        name,
        description,
        compat,
        source: PackSource::Local,
        enabled: false,
    })
}

fn parse_format_range(pack: &serde_json::Value) -> (u32, u32) {
    if let (Some(min), Some(max)) = (pack.get("min_format"), pack.get("max_format")) {
        let min_v = format_value(min);
        let max_v = format_value(max);
        if min_v > 0 && max_v > 0 {
            return (min_v, max_v);
        }
    }

    if let Some(supported) = pack.get("supported_formats") {
        if let Some(arr) = supported.as_array()
            && arr.len() == 2
        {
            return (
                arr[0].as_u64().unwrap_or(0) as u32,
                arr[1].as_u64().unwrap_or(0) as u32,
            );
        }
        if let Some(obj) = supported.as_object() {
            let min = obj
                .get("min_inclusive")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32;
            let max = obj
                .get("max_inclusive")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32;
            return (min, max);
        }
        if let Some(n) = supported.as_u64() {
            return (n as u32, n as u32);
        }
    }

    if let Some(fmt) = pack.get("pack_format").and_then(|v| v.as_u64()) {
        return (fmt as u32, fmt as u32);
    }

    (0, u32::MAX)
}

fn format_value(v: &serde_json::Value) -> u32 {
    if let Some(n) = v.as_u64() {
        return n as u32;
    }
    if let Some(arr) = v.as_array()
        && let Some(major) = arr.first().and_then(|v| v.as_u64())
    {
        return major as u32;
    }
    0
}

/// How many files [`extract_zip`] writes at once.
const EXTRACT_THREADS: usize = 16;

/// Unpacks a pack's archive into `dest`. Its thousands of small files
/// written in turn took ten seconds or more (each one made is a file for
/// the system to check), so they are written together: the archive is all
/// in memory, and each thread reads it for itself.
fn extract_zip(data: &[u8], dest: &Path) -> Result<(), PackError> {
    use std::sync::atomic::AtomicUsize;
    let start = std::time::Instant::now();
    let open = || {
        zip::ZipArchive::new(std::io::Cursor::new(data))
            .map_err(|e| PackError::Extract(e.to_string()))
    };
    let _ = std::fs::create_dir_all(dest);
    let count = open()?.len();
    let next = AtomicUsize::new(0);
    let failed = std::sync::Mutex::new(None);
    std::thread::scope(|scope| {
        for _ in 0..EXTRACT_THREADS.min(count) {
            scope.spawn(|| {
                let unpacked = open().and_then(|mut archive| {
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        if index >= count || failed.lock().unwrap().is_some() {
                            return Ok(());
                        }
                        extract_entry(&mut archive, index, dest)?;
                    }
                });
                if let Err(error) = unpacked {
                    failed.lock().unwrap().get_or_insert(error);
                }
            });
        }
    });
    if let Some(error) = failed.into_inner().unwrap() {
        return Err(error);
    }
    tracing::info!(
        "Extracted resource pack to {} ({count} entries in {:.2?})",
        dest.display(),
        start.elapsed()
    );
    Ok(())
}

/// One of an archive's entries, written under `dest`; one that would land
/// outside it is passed over.
fn extract_entry(
    archive: &mut zip::ZipArchive<std::io::Cursor<&[u8]>>,
    index: usize,
    dest: &Path,
) -> Result<(), PackError> {
    let extract = |e: &dyn std::fmt::Display| PackError::Extract(e.to_string());
    let mut file = archive.by_index(index).map_err(|e| extract(&e))?;
    let Some(enclosed) = file.enclosed_name() else {
        return Ok(());
    };
    let out_path = dest.join(enclosed);
    if file.is_dir() {
        let _ = std::fs::create_dir_all(&out_path);
        return Ok(());
    }
    if let Some(parent) = out_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut out = std::fs::File::create(&out_path).map_err(|e| extract(&e))?;
    std::io::copy(&mut file, &mut out).map_err(|e| extract(&e))?;
    Ok(())
}

#[cfg(test)]
mod extract_tests {
    use std::io::Write;

    /// Every entry is written where it belongs, nested ones too, an entry
    /// that climbs out of the folder is left, and a broken archive fails.
    #[test]
    fn an_archive_unpacks_whole() {
        let mut data = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(&mut data));
            let options = zip::write::SimpleFileOptions::default();
            for index in 0..200 {
                zip.start_file(
                    format!("assets/vr/models/{}/m{index}.json", index % 7),
                    options,
                )
                .unwrap();
                zip.write_all(format!("{{\"n\":{index}}}").as_bytes())
                    .unwrap();
            }
            zip.start_file("pack.mcmeta", options).unwrap();
            zip.write_all(b"{}").unwrap();
            zip.start_file("../outside.txt", options).unwrap();
            zip.write_all(b"no").unwrap();
            zip.finish().unwrap();
        }
        let dest = crate::test_util::test_temp_dir("extract").join("pack");
        super::extract_zip(&data, &dest).unwrap();
        for index in [0, 57, 199] {
            let path = dest.join(format!("assets/vr/models/{}/m{index}.json", index % 7));
            assert_eq!(
                std::fs::read_to_string(path).unwrap(),
                format!("{{\"n\":{index}}}")
            );
        }
        assert!(dest.join("pack.mcmeta").is_file());
        assert!(!dest.parent().unwrap().join("outside.txt").exists());
        assert!(super::extract_zip(b"not a zip", &dest).is_err());
        let _ = std::fs::remove_dir_all(dest.parent().unwrap());
    }
}

#[cfg(test)]
mod progress_tests {
    use std::sync::atomic::Ordering;

    use super::{PackProgress, PackStage};

    /// The bar's share runs through the download by its bytes, then the
    /// unpacking, then the assets' rebuilding.
    #[test]
    fn a_pack_s_progress_is_one_share() {
        let progress = PackProgress::default();
        assert_eq!(progress.fraction(0.0), 0.0);
        progress.total.store(200, Ordering::Relaxed);
        progress.downloaded.store(100, Ordering::Relaxed);
        assert!((progress.fraction(0.0) - 0.3).abs() < 1e-6);
        progress.set_stage(PackStage::Unpacking);
        assert_eq!(progress.fraction(0.0), 0.65);
        progress.set_stage(PackStage::Loading);
        assert!((progress.fraction(0.5) - 0.85).abs() < 1e-6);
        assert_eq!(PackProgress::loading().fraction(1.0), 1.0);
    }
}
