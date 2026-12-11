//! Catalog of model builds and where they live on disk.
//! Sizes and memory peaks are OsaurusAI's published numbers (M5 Max, 1024 x 1024).

use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Debug, Clone, Serialize)]
pub struct ModelBuild {
    pub id: &'static str,
    pub label: &'static str,
    pub repo: &'static str,
    /// The repo commit that gets downloaded and loaded. Pinning it fixes the
    /// hash of every weight file, so a later change to the repo cannot alter
    /// what this app runs. Move a pin deliberately.
    pub revision: &'static str,
    pub download_gb: f32,
    pub peak_gib: f32,
    /// Smallest Mac this build is comfortable on.
    pub min_ram_gb: u32,
    pub note: &'static str,
}

pub const BUILDS: &[ModelBuild] = &[
    ModelBuild {
        id: "8bit",
        label: "8-bit",
        repo: "OsaurusAI/Ideogram-4.6-dev-mflux-8bit",
        revision: "572fe0967c7a4cfd428cb6aad9875a7c80a6d117",
        download_gb: 18.8,
        peak_gib: 18.75,
        min_ram_gb: 36,
        note: "Closest to full precision. Best default when it fits.",
    },
    ModelBuild {
        id: "6bit",
        label: "6-bit",
        repo: "OsaurusAI/Ideogram-4.6-dev-mflux-6bit",
        revision: "c3bdaa6322990784684b14d50a4ae9c963b31225",
        download_gb: 14.8,
        peak_gib: 16.59,
        min_ram_gb: 32,
        note: "Balanced size and fidelity.",
    },
    ModelBuild {
        id: "4bit",
        label: "4-bit",
        repo: "OsaurusAI/Ideogram-4.6-dev-mflux-4bit",
        revision: "12457b1c9a8a5ae560a77acd8ff23598e59ce428",
        download_gb: 10.7,
        peak_gib: 14.43,
        min_ram_gb: 24,
        note: "Smallest. Drifts furthest from the reference output.",
    },
    ModelBuild {
        id: "bf16",
        label: "BF16 (full precision)",
        repo: "ideogram-ai/Ideogram-4.6-dev",
        revision: "3293483fef40536b15b2edbb9696ecb870432493",
        download_gb: 35.0,
        peak_gib: 31.81,
        min_ram_gb: 64,
        note: "Official weights. Gated: accept the license on Hugging Face first. Untested with this app.",
    },
];

pub fn build(id: &str) -> Option<&'static ModelBuild> {
    BUILDS.iter().find(|b| b.id == id)
}

pub fn recommended(ram_gb: u32) -> Option<&'static ModelBuild> {
    ["8bit", "6bit", "4bit"].iter().filter_map(|id| build(id)).find(|b| ram_gb >= b.min_ram_gb)
}

/// Installed RAM in GB, rounded. 0 when it cannot be read.
pub fn system_ram_gb() -> u32 {
    static RAM: OnceLock<u32> = OnceLock::new();
    *RAM.get_or_init(read_system_ram_gb)
}

fn read_system_ram_gb() -> u32 {
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("/usr/sbin/sysctl").args(["-n", "hw.memsize"]).output() {
            if let Ok(bytes) = String::from_utf8_lossy(&out.stdout).trim().parse::<u64>() {
                return (bytes as f64 / (1u64 << 30) as f64).round() as u32;
            }
        }
        0
    }
    #[cfg(not(target_os = "macos"))]
    {
        std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|s| {
                s.lines()
                    .find(|l| l.starts_with("MemTotal:"))
                    .and_then(|l| l.split_whitespace().nth(1).and_then(|kb| kb.parse::<u64>().ok()))
            })
            .map(|kb| (kb as f64 / (1u64 << 20) as f64).round() as u32)
            .unwrap_or(0)
    }
}

/// Hugging Face hub cache root, honouring the same env vars huggingface_hub does.
pub fn hf_cache_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("HF_HUB_CACHE") {
        return PathBuf::from(p);
    }
    if let Some(p) = std::env::var_os("HF_HOME") {
        return PathBuf::from(p).join("hub");
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    home.join(".cache").join("huggingface").join("hub")
}

pub fn repo_cache_dir(repo: &str) -> PathBuf {
    hf_cache_dir().join(format!("models--{}", repo.replace('/', "--")))
}

/// The folder a build's pinned revision is downloaded to and loaded from.
pub fn snapshot_dir(build: &ModelBuild) -> PathBuf {
    repo_cache_dir(build.repo).join("snapshots").join(build.revision)
}

/// Bytes of a repo that are on disk, finished or still arriving: what a
/// download's progress is measured by. `repo_dir` is `repo_cache_dir(repo)`.
///
/// Everything a download writes passes through the repo's `blobs` folder. A
/// file grows there as `<name>.<id>.incomplete`. Once it is complete the hub
/// client (1.x) moves a large file into a store shared by every repo,
/// `<cache>/blobs`, and leaves a link to it in the repo's folder, so links
/// are followed: skipping them made the count fall each time a file finished.
pub fn downloaded_bytes(repo_dir: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(repo_dir.join("blobs")) else { return 0 };
    rd.flatten().filter_map(|e| std::fs::metadata(e.path()).ok()).filter(|m| m.is_file()).map(|m| m.len()).sum()
}

/// Removes what an interrupted download left in a repo's `blobs` folder. The
/// hub client gives every attempt's partial files new names and cannot resume
/// them, so after a quit in the middle of a download they only take up disk
/// space (gigabytes of it) and would count towards the next attempt's progress.
pub fn remove_partial_downloads(repo_dir: &Path) {
    let Ok(rd) = std::fs::read_dir(repo_dir.join("blobs")) else { return };
    for entry in rd.flatten() {
        if entry.file_name().to_string_lossy().ends_with(".incomplete") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cache folder laid out the way huggingface_hub 1.33 leaves it part of
    /// the way through a download: one small file, one finished weight file
    /// (moved to the shared store, linked from the repo) and one arriving.
    #[test]
    fn download_progress_counts_finished_files_in_the_shared_store() {
        let cache = std::env::temp_dir().join(format!("studio-models-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&cache);
        let repo = cache.join("models--Someone--Some-Model");
        let (blobs, store) = (repo.join("blobs"), cache.join("blobs").join("ab"));
        std::fs::create_dir_all(&blobs).unwrap();
        std::fs::create_dir_all(&store).unwrap();
        std::fs::create_dir_all(repo.join("snapshots").join("rev")).unwrap();

        std::fs::write(blobs.join("smallconfig"), vec![0u8; 100]).unwrap();
        std::fs::write(store.join("abfinished"), vec![0u8; 5000]).unwrap();
        std::os::unix::fs::symlink("../../blobs/ab/abfinished", blobs.join("finished")).unwrap();
        std::fs::write(blobs.join("arriving.1b1ef2eb.incomplete"), vec![0u8; 700]).unwrap();
        // The snapshot links to the same blobs and must not be counted again.
        std::os::unix::fs::symlink("../../blobs/finished", repo.join("snapshots/rev/weights.safetensors")).unwrap();

        assert_eq!(downloaded_bytes(&repo), 100 + 5000 + 700);

        // After a quit mid-download only the unusable partial file goes.
        remove_partial_downloads(&repo);
        assert_eq!(downloaded_bytes(&repo), 100 + 5000);
        assert!(blobs.join("finished").exists() && blobs.join("smallconfig").exists());

        assert_eq!(downloaded_bytes(&cache.join("models--Not--Downloaded")), 0);
        let _ = std::fs::remove_dir_all(&cache);
    }
}
