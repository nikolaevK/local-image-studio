//! Catalog of model builds and where they live on disk.
//! Ideogram's sizes and memory peaks are OsaurusAI's published numbers (M5 Max,
//! 1024 x 1024); Qwen-Image-2.1's were measured with this app's worker.

use crate::params;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Which model a build is. The two differ in how much memory a job needs
/// (`params::estimated_peak_gib`) and in how the worker runs them.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Family {
    Ideogram46,
    Qwen21,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelBuild {
    pub id: &'static str,
    pub family: Family,
    /// The model's name, shown before the build's label.
    pub model: &'static str,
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
    /// Sampling steps of a job that names none.
    pub steps: u32,
    pub license: &'static str,
    pub note: &'static str,
}

const IDEOGRAM: &str = "Ideogram 4.6 Dev";
const IDEOGRAM_LICENSE: &str = "Ideogram 4.6 Non-Commercial Model Agreement";
const QWEN: &str = "Qwen-Image-2.1";
const QWEN_LICENSE: &str = "Qwen Research License";

pub const BUILDS: &[ModelBuild] = &[
    ModelBuild {
        id: "8bit",
        family: Family::Ideogram46,
        model: IDEOGRAM,
        label: "8-bit",
        repo: "OsaurusAI/Ideogram-4.6-dev-mflux-8bit",
        revision: "572fe0967c7a4cfd428cb6aad9875a7c80a6d117",
        download_gb: 18.8,
        peak_gib: 18.75,
        min_ram_gb: 36,
        steps: 12,
        license: IDEOGRAM_LICENSE,
        note: "Closest to full precision. Best default when it fits.",
    },
    ModelBuild {
        id: "6bit",
        family: Family::Ideogram46,
        model: IDEOGRAM,
        label: "6-bit",
        repo: "OsaurusAI/Ideogram-4.6-dev-mflux-6bit",
        revision: "c3bdaa6322990784684b14d50a4ae9c963b31225",
        download_gb: 14.8,
        peak_gib: 16.59,
        min_ram_gb: 32,
        steps: 12,
        license: IDEOGRAM_LICENSE,
        note: "Balanced size and fidelity.",
    },
    ModelBuild {
        id: "4bit",
        family: Family::Ideogram46,
        model: IDEOGRAM,
        label: "4-bit",
        repo: "OsaurusAI/Ideogram-4.6-dev-mflux-4bit",
        revision: "12457b1c9a8a5ae560a77acd8ff23598e59ce428",
        download_gb: 10.7,
        peak_gib: 14.43,
        min_ram_gb: 24,
        steps: 12,
        license: IDEOGRAM_LICENSE,
        note: "Smallest. Drifts furthest from the reference output.",
    },
    ModelBuild {
        id: "bf16",
        family: Family::Ideogram46,
        model: IDEOGRAM,
        label: "BF16 (full precision)",
        repo: "ideogram-ai/Ideogram-4.6-dev",
        revision: "3293483fef40536b15b2edbb9696ecb870432493",
        download_gb: 35.0,
        peak_gib: 31.81,
        min_ram_gb: 64,
        steps: 12,
        license: IDEOGRAM_LICENSE,
        note: "Official weights. Gated: accept the license on Hugging Face first. Untested with this app.",
    },
    // Qwen-Image-2.1: Alibaba's official checkpoints, stored at full precision.
    // The worker quantizes them to 8 bits as it loads them, so `peak_gib` is far
    // below what the download's size suggests.
    ModelBuild {
        id: "qwen21-turbo",
        family: Family::Qwen21,
        model: QWEN,
        label: "Turbo, 8-bit",
        repo: "Qwen/Qwen-Image-2.1-Turbo",
        revision: "fc13ba1986fcb905854dc8de2f52eee395f49b5b",
        download_gb: 32.5,
        peak_gib: 23.9,
        min_ram_gb: 36,
        steps: 8,
        license: QWEN_LICENSE,
        note: "The fast version: 8 steps, about 15 s for a 1K image on an M5 Max.",
    },
    ModelBuild {
        id: "qwen21",
        family: Family::Qwen21,
        model: QWEN,
        label: "8-bit",
        repo: "Qwen/Qwen-Image-2.1",
        revision: "b3179ad355be050328e483a9dfdd9e60cd62adfa",
        download_gb: 33.1,
        peak_gib: 23.9,
        min_ram_gb: 36,
        steps: 40,
        license: QWEN_LICENSE,
        note: "The full model: 40 steps, about five times slower than Turbo.",
    },
];

impl ModelBuild {
    /// Estimated peak memory of one image with this build, in GiB.
    /// `references` are the sizes the reference images are read at.
    pub fn estimated_peak_gib(&self, low_memory: bool, output: (u32, u32), references: &[(u32, u32)]) -> f64 {
        match self.family {
            Family::Ideogram46 => params::estimated_peak_gib(self.peak_gib as f64, low_memory, output, references),
            Family::Qwen21 => params::qwen21_peak_gib(self.peak_gib as f64, output, references.len()),
        }
    }

    /// The largest picture the model draws, in pixels. Qwen-Image-2.1's own
    /// sizes end at about four megapixels: 2048 x 2048, 2400 x 1792.
    pub fn max_area(&self) -> u64 {
        match self.family {
            Family::Ideogram46 => params::MAX_AREA,
            Family::Qwen21 => 2400 * 1792,
        }
    }
}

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

    #[test]
    fn qwen_builds_sit_beside_ideogram_ones() {
        let mut ids: Vec<_> = BUILDS.iter().map(|b| b.id).collect();
        ids.dedup();
        assert_eq!(ids.len(), BUILDS.len());
        // The recommendation stays an Ideogram build on every Mac.
        for ram in [24, 36, 64, 128] {
            assert_eq!(recommended(ram).unwrap().family, Family::Ideogram46);
        }

        let turbo = build("qwen21-turbo").unwrap();
        assert_eq!((turbo.model, turbo.steps, build("qwen21").unwrap().steps), ("Qwen-Image-2.1", 8, 40));
        // Every 2K size the app offers is one the model draws; no 4K size is.
        for (w, h) in [(1, 1), (4, 5), (3, 4), (2, 3), (9, 16), (4, 3), (3, 2), (16, 9), (21, 9)] {
            let area = |base| {
                let (w, h) = params::size_for(w, h, base);
                w as u64 * h as u64
            };
            assert!(area(2048) <= turbo.max_area() && area(4096) > turbo.max_area());
        }
        // A 64 GB Mac holds the largest job the app can ask of it: a 2K image
        // from the image being edited and five more. The smallest Mac the
        // build is offered on makes and edits 1K images.
        let limit = |ram: f64| ram * params::MEMORY_SHARE;
        assert!(turbo.estimated_peak_gib(false, (2048, 2048), &[(1024, 1024); 6]) < limit(64.0));
        assert!(turbo.estimated_peak_gib(false, (1024, 1024), &[(1024, 1024)]) < limit(turbo.min_ram_gb as f64));
        assert!(turbo.estimated_peak_gib(false, (2048, 2048), &[]) > limit(turbo.min_ram_gb as f64));
    }
}
