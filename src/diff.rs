//! Minimal deterministic unified diff output for fix previews.

fn lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        Vec::new()
    } else {
        text.lines().collect()
    }
}

/// Render a unified diff between `original` and `updated` for `artifact`.
/// Returns an empty string when the texts are identical.
pub fn unified_diff(artifact: &str, original: &str, updated: &str) -> String {
    if original == updated {
        return String::new();
    }
    let old = lines(original);
    let new = lines(updated);
    let mut prefix = 0usize;
    while prefix < old.len() && prefix < new.len() && old[prefix] == new[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < old.len() - prefix
        && suffix < new.len() - prefix
        && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let old_changed = &old[prefix..old.len() - suffix];
    let new_changed = &new[prefix..new.len() - suffix];
    let old_start = if old_changed.is_empty() {
        0
    } else {
        prefix + 1
    };
    let new_start = if new_changed.is_empty() {
        0
    } else {
        prefix + 1
    };
    let mut out = String::new();
    out.push_str(&format!("--- a/{artifact}\n"));
    out.push_str(&format!("+++ b/{artifact}\n"));
    out.push_str(&format!(
        "@@ -{},{} +{},{} @@\n",
        old_start,
        old_changed.len(),
        new_start,
        new_changed.len()
    ));
    for line in &old[..prefix] {
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }
    for line in old_changed {
        out.push('-');
        out.push_str(line);
        out.push('\n');
    }
    for line in new_changed {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
    for line in &old[old.len() - suffix..] {
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_header_and_changes() {
        let diff = unified_diff("a.txt", "one\ntwo\nthree\n", "one\nTWO\nthree\n");
        assert!(diff.contains("--- a/a.txt"), "{diff}");
        assert!(diff.contains("+++ b/a.txt"), "{diff}");
        assert!(diff.contains("-two"), "{diff}");
        assert!(diff.contains("+TWO"), "{diff}");
        assert_eq!(unified_diff("a", "same", "same"), "");
    }
}
