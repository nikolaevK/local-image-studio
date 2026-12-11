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

/// Bytes on disk under `dir`, counting files once (the HF cache symlinks
/// snapshots to blobs, so symlinks are skipped).
pub fn dir_size(dir: &Path) -> u64 {
    let mut total = 0;
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    for entry in rd.flatten() {
        let Ok(meta) = entry.path().symlink_metadata() else { continue };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            total += dir_size(&entry.path());
        } else {
            total += meta.len();
        }
    }
    total
}
