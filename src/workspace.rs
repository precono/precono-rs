//! Workspace path safety and atomic file writes used by the CLI, MCP server
//! and repair workflow.

use std::path::{Component, Path, PathBuf};

/// Canonicalize a workspace root directory.
pub fn canonical_root(root: &Path) -> Result<PathBuf, String> {
    let canonical = std::fs::canonicalize(root)
        .map_err(|error| format!("cannot access workspace root {}: {error}", root.display()))?;
    if !canonical.is_dir() {
        return Err(format!(
            "workspace root {} is not a directory",
            canonical.display()
        ));
    }
    Ok(canonical)
}

/// Resolve an artifact path from a diagnostic against a workspace root and
/// reject paths that escape the root through traversal or symlinks.
///
/// Relative paths are resolved against the root. Absolute paths are accepted
/// only when the canonical file remains inside the root.
pub fn resolve_artifact(root: &Path, artifact: &str) -> Result<(String, PathBuf), String> {
    if artifact.is_empty() {
        return Err("artifact path must not be empty".to_string());
    }
    let root = canonical_root(root)?;
    let cleaned = artifact.strip_prefix("file://").unwrap_or(artifact);
    let path = Path::new(cleaned);
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(format!("artifact `{artifact}` escapes the workspace root"));
    }
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    let canonical = std::fs::canonicalize(&candidate)
        .map_err(|error| format!("cannot access artifact `{artifact}`: {error}"))?;
    if !canonical.starts_with(&root) {
        return Err(format!("artifact `{artifact}` escapes the workspace root"));
    }
    if !canonical.is_file() {
        return Err(format!("artifact `{artifact}` is not a file"));
    }
    Ok((artifact.to_string(), canonical))
}

/// Resolve a relative path inside the workspace root without requiring the
/// target to exist yet (used for output files such as baselines).
pub fn resolve_output_path(root: &Path, relative: &str, what: &str) -> Result<PathBuf, String> {
    let root = canonical_root(root)?;
    let path = Path::new(relative);
    if path.is_absolute()
        || path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(format!(
            "{what} `{relative}` must be a relative path inside the workspace"
        ));
    }
    let candidate = root.join(path);
    if let Some(parent) = candidate.parent() {
        if let Ok(canonical_parent) = std::fs::canonicalize(parent) {
            if !canonical_parent.starts_with(&root) {
                return Err(format!("{what} `{relative}` escapes the workspace root"));
            }
        }
    }
    Ok(candidate)
}

/// Write bytes to `path` through a temporary file in the same directory and a
/// rename, leaving the original file untouched if writing fails.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("precono");
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let temp = parent.join(format!(
        ".{file_name}.precono-tmp-{}-{nonce}",
        std::process::id()
    ));
    std::fs::write(&temp, bytes)
        .map_err(|error| format!("cannot write {}: {error}", temp.display()))?;
    if let Err(error) = std::fs::rename(&temp, path) {
        let _ = std::fs::remove_file(&temp);
        return Err(format!("cannot replace {}: {error}", path.display()));
    }
    Ok(())
}

/// Write a set of files atomically as one transaction. If a later write fails,
/// earlier files are restored to their original bytes (or removed when they
/// did not exist before the transaction).
pub fn write_files_transactional(changes: &[(PathBuf, Vec<u8>)]) -> Result<(), String> {
    let mut originals: Vec<(PathBuf, Option<Vec<u8>>)> = Vec::with_capacity(changes.len());
    for (path, bytes) in changes {
        let original = std::fs::read(path).ok();
        originals.push((path.clone(), original));
        if let Err(error) = write_atomic(path, bytes) {
            for (previous, original) in originals.iter().rev() {
                match original {
                    Some(data) => {
                        let _ = write_atomic(previous, data);
                    }
                    None => {
                        let _ = std::fs::remove_file(previous);
                    }
                }
            }
            return Err(format!(
                "{error}; rolled back {} previously written file(s)",
                originals.len().saturating_sub(1)
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_parent_traversal() {
        let root = std::env::temp_dir();
        let error = resolve_artifact(&root, "../etc/passwd").unwrap_err();
        assert!(error.contains("escapes"), "{error}");
    }
    #[test]
    fn transactional_writes_roll_back_on_failure() {
        let base = std::env::temp_dir().join(format!(
            "precono-transaction-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let first = base.join("a.txt");
        std::fs::write(&first, "original").unwrap();
        let missing_parent = base.join("missing").join("b.txt");
        let changes = vec![
            (first.clone(), b"updated".to_vec()),
            (missing_parent, b"new".to_vec()),
        ];
        let error = write_files_transactional(&changes).unwrap_err();
        assert!(error.contains("rolled back"), "{error}");
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "original");
    }
}
