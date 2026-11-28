use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result, bail};

static NEXT_TEMP_ID: AtomicUsize = AtomicUsize::new(0);

/// A directory created exclusively by this render job. Because creation uses
/// `create_dir` and never reuses an existing path, recursive cleanup in `Drop`
/// can only remove storage owned by this job.
pub(crate) struct ExclusiveTempDir {
    path: PathBuf,
}

impl ExclusiveTempDir {
    pub(crate) fn create(parent: &Path, prefix: &str) -> Result<Self> {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create temporary parent {}", parent.display()))?;
        let pid = std::process::id();
        for _ in 0..1024 {
            let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            let candidate = parent.join(format!(
                ".{}-{}-{}-{:x}",
                sanitize_prefix(prefix),
                pid,
                id,
                nanos
            ));
            match std::fs::create_dir(&candidate) {
                Ok(()) => return Ok(Self { path: candidate }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(error).with_context(|| {
                        format!(
                            "create exclusive temporary directory {}",
                            candidate.display()
                        )
                    });
                }
            }
        }
        bail!(
            "could not allocate a unique temporary directory below {}",
            parent.display()
        );
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ExclusiveTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn sanitize_prefix(prefix: &str) -> String {
    let filtered: String = prefix
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '-'
            }
        })
        .take(48)
        .collect();
    if filtered.is_empty() {
        "job".to_string()
    } else {
        filtered
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directories_are_exclusive_and_cleaned() {
        let root = std::env::temp_dir().join(format!(
            "hl-render-jobtemp-test-{}-{}",
            std::process::id(),
            NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&root).unwrap();
        let first = ExclusiveTempDir::create(&root, "job").unwrap();
        let first_path = first.path().to_path_buf();
        assert!(first_path.is_dir());
        std::fs::write(first_path.join("owned.bin"), b"owned").unwrap();
        drop(first);
        assert!(!first_path.exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
