use crate::manifest::find_flag_yaml;
use crate::{Args, Res};
use std::fs;
use std::path::Path;

/// Finds `# comment` lines inside a `>` or `|` block scalar. YAML keeps them as part of the value, not as comments.
pub fn block_scalar_comments(yaml: &str) -> Vec<(usize, String)> {
    let mut found = vec![];
    let mut parent_indent: Option<usize> = None;
    for (i, line) in yaml.lines().enumerate() {
        let trimmed = line.trim();
        let indent = line.len() - line.trim_start().len();
        if let Some(parent) = parent_indent {
            if trimmed.is_empty() || indent > parent {
                if trimmed == "#" || trimmed.starts_with("# ") {
                    found.push((i + 1, trimmed.to_string()));
                }
                continue;
            }
            parent_indent = None;
        }
        if starts_block_scalar(trimmed) {
            parent_indent = Some(indent);
        }
    }
    found
}

fn starts_block_scalar(trimmed: &str) -> bool {
    let rest = trimmed.trim_start_matches("- ");
    let Some((key, value)) = rest.split_once(':') else { return false };
    let value = value.trim();
    !key.is_empty()
        && !key.starts_with('#')
        && value.starts_with(['>', '|'])
        && value[1..].chars().all(|c| matches!(c, '+' | '-' | '0'..='9'))
}

pub fn lint_file(path: &Path) -> Res<Vec<String>> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(block_scalar_comments(&text)
        .into_iter()
        .map(|(n, c)| {
            format!(
                "{}:{n}: '{c}' is inside a block scalar, so YAML treats it as value text; move it above the key",
                path.display()
            )
        })
        .collect())
}

/// Lints feature.yaml and flag.yaml of the flag's feature directory.
pub fn lint_feature(flag_yaml: &Path) -> Res<Vec<String>> {
    let mut problems = lint_file(flag_yaml)?;
    let feature = flag_yaml.with_file_name("feature.yaml");
    if feature.is_file() {
        problems.extend(lint_file(&feature)?);
    }
    Ok(problems)
}

pub fn cmd_lint(a: &Args) -> Res<()> {
    let flag_yaml = find_flag_yaml(&a.repo()?, a.flag_key()?)?;
    let problems = lint_feature(&flag_yaml)?;
    for p in &problems {
        eprintln!("{p}");
    }
    if problems.is_empty() {
        println!("lint ok");
        Ok(())
    } else {
        Err(format!("{} problem(s) found", problems.len()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_comment_inside_folded_block() {
        let y = "docs:\n  # fine\n  permissions: >\n    View segments.\n    # evidence: x\n  ui_path: \"a\"\n";
        assert_eq!(block_scalar_comments(y), vec![(5, "# evidence: x".to_string())]);
    }

    #[test]
    fn accepts_comment_above_key_and_after_block() {
        let y = "docs:\n  # evidence: x\n  permissions: >-\n    View segments.\n  # evidence: y\n  ui_path: \"a\"\n";
        assert!(block_scalar_comments(y).is_empty());
    }

    #[test]
    fn ignores_hash_prose_such_as_pr_numbers() {
        let y = "description: >\n  Shipped in\n  #26480 and #26481.\n";
        assert!(block_scalar_comments(y).is_empty());
    }

    #[test]
    fn handles_list_items_and_literals() {
        let y = "limits:\n  - note: |\n      text\n      # inside\n  - other: x\n# top\n";
        assert_eq!(block_scalar_comments(y).len(), 1);
    }
}
