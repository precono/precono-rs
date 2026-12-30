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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_parent_traversal() {
        let root = std::env::temp_dir();
        let error = resolve_artifact(&root, "../etc/passwd").unwrap_err();
        assert!(error.contains("escapes"), "{error}");
    }
}
