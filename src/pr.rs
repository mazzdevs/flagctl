use crate::judge;
use crate::lint;
use crate::manifest::{find_flag_yaml, read_rollout, schedule_table};
use crate::{Args, Res};
use std::fs;
use std::path::Path;
use std::process::Command;

const PROTECTED: [&str; 3] = ["main", "master", "develop"];

fn git(repo: &Path, args: &[&str]) -> Res<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(repo)
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

pub fn cmd_pr(a: &Args) -> Res<()> {
    let flag = a.flag_key()?;
    let repo = a.repo()?;
    let flag_yaml = find_flag_yaml(&repo, flag)?;
    let dir = flag_yaml.parent().ok_or("flag.yaml has no parent directory")?;
    let text = fs::read_to_string(&flag_yaml).map_err(|e| e.to_string())?;
    let problems = lint::lint_feature(&flag_yaml)?;
    if !problems.is_empty() {
        return Err(format!("manifest lint failed:\n{}", problems.join("\n")));
    }
    let rollout = read_rollout(&text);
    let kind = if rollout.is_some() { "rollout" } else { "dark create or rollback" };

    // A production-changing PR must carry a real Risk Assessment.
    let body = match &rollout {
        Some((start, steps, hours)) => {
            let path = a
                .opt("risk-file")
                .ok_or("rollout PRs need --risk-file with a completed ## Risk Assessment")?;
            let risk = fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
            if risk.contains("TODO") || !risk.contains("## Risk Assessment") {
                return Err("risk file must contain '## Risk Assessment' and no TODO placeholders".into());
            }
            format!("{}\n\n{}", risk.trim_end(), schedule_table(flag, start, steps, *hours))
        }
        None => match a.opt("risk-file") {
            Some(path) => fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?,
            None => format!("Day-0 dark create for `{flag}`: production_rollout is empty, lower environments enabled."),
        },
    };

    if a.opt("skip-judge").is_none() {
        // Dark creates have no production exposure, so only clarity is judged.
        let only: &[&str] = if rollout.is_some() { &[] } else { &["succinct"] };
        let report = judge::evaluate(&body, &format!("PR body for {flag}"), a.opt("checks"), a.opt("model"), only)?;
        report.print();
        let min: u8 = a.opt("min-score").unwrap_or("7").parse().map_err(|_| "bad --min-score")?;
        if report.fails(min) {
            return Err(format!("judge scored the PR body below {min}/10; fix it or pass --skip-judge"));
        }
    }

    let rel = dir.strip_prefix(&repo).unwrap_or(dir).to_string_lossy().to_string();
    let mut branch = git(&repo, &["rev-parse", "--abbrev-ref", "HEAD"])?;
    if PROTECTED.contains(&branch.as_str()) {
        branch = format!("pida/flag-{}", flag.replace('.', "-"));
        git(&repo, &["switch", "-c", &branch])?;
    }
    git(&repo, &["add", &rel])?;
    git(&repo, &["commit", "-m", &format!("feat(flags): {flag} ({kind})"), "--", &rel])?;
    git(&repo, &["push", "-u", "origin", &branch])?;

    let title = format!("feat(flags): {flag}");
    let mut args = vec!["pr", "create", "--title", &title, "--body", &body];
    if let Some(base) = a.opt("base") {
        args.extend(["--base", base]);
    }
    if a.opt("draft").is_some() {
        args.push("--draft");
    }
    let out = Command::new("gh")
        .args(&args)
        .current_dir(&repo)
        .output()
        .map_err(|e| format!("gh: {e}"))?;
    if !out.status.success() {
        return Err(format!("gh pr create failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    println!("{}", String::from_utf8_lossy(&out.stdout).trim());
    Ok(())
}
