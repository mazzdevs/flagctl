use crate::{Args, Res};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn valid_flag_key(k: &str) -> Res<()> {
    let ok = !k.is_empty()
        && k.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-')
        && !k.starts_with(['.', '-'])
        && !k.ends_with(['.', '-']);
    if ok {
        Ok(())
    } else {
        Err(format!("invalid flag key '{k}' (lowercase, dot/hyphen separated)"))
    }
}

fn yaml_str(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn parse_steps(s: &str) -> Res<Vec<u32>> {
    let steps: Vec<u32> = s
        .split(',')
        .map(|p| p.trim().parse::<u32>().map_err(|_| format!("bad step '{p}'")))
        .collect::<Res<_>>()?;
    if steps.is_empty() || steps.windows(2).any(|w| w[0] >= w[1]) {
        return Err("steps must strictly increase".into());
    }
    if steps.iter().any(|&p| p == 0 || p > 100) || steps.last() != Some(&100) {
        return Err("steps must be 1-100 and end at 100".into());
    }
    Ok(steps)
}

fn valid_rfc3339_utc(s: &str) -> bool {
    let b = s.as_bytes();
    s.len() == 20
        && s.ends_with('Z')
        && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b'T'
        && b[13] == b':'
        && b[16] == b':'
        && s.chars()
            .enumerate()
            .all(|(i, c)| matches!(i, 4 | 7 | 10 | 13 | 16 | 19) || c.is_ascii_digit())
}

fn rollout_block(start: &str, steps: &[u32], hours: u32, strategy: &str, ctx: Option<&str>) -> String {
    let mut s = format!(
        "production_rollout:\n  - stage: \"ramp\"\n    start_at: {}\n    progressive:\n      strategy: {strategy}\n",
        yaml_str(start)
    );
    if let Some(c) = ctx {
        s += &format!("      context_kind: {}\n", yaml_str(c));
    }
    s += &format!("      step_duration_hours: {hours}\n      steps:\n");
    for p in steps {
        s += &format!("        - percent: {p}\n");
    }
    s
}

/// (start_at, percents, step_duration_hours) of the first stage with a progressive ramp.
pub fn read_rollout(text: &str) -> Option<(String, Vec<u32>, u32)> {
    let value = |prefix: &str| {
        text.lines()
            .find_map(|l| l.trim().strip_prefix(prefix).map(|v| v.trim().trim_matches('"').to_string()))
    };
    let start = value("start_at:")?;
    let hours = value("step_duration_hours:")?.parse().ok()?;
    let steps: Vec<u32> = text
        .lines()
        .filter_map(|l| l.trim().strip_prefix("- percent:").and_then(|v| v.trim().parse().ok()))
        .collect();
    (!steps.is_empty()).then_some((start, steps, hours))
}

pub fn schedule_table(flag: &str, start: &str, steps: &[u32], hours: u32) -> String {
    let mut s = format!("### Rollout schedule: `{flag}`\n\n| Step | Percent | Time (UTC) |\n|---|---|---|\n");
    for (i, p) in steps.iter().enumerate() {
        let when = if i == 0 {
            start.to_string()
        } else {
            format!("{start} + {}h", i as u32 * hours)
        };
        s += &format!("| {} | {p}% | {when} |\n", i + 1);
    }
    s + "\nReplace times with a trusted reconciler dry run before requesting review.\n"
}

const RISK_SKELETON: &str =
    "## Risk Assessment\n\n- **Blast radius:** TODO\n- **Rollback:** TODO\n- **Detection:** TODO\n- **Dependencies:** TODO\n";

fn slug_of(flag: &str) -> &str {
    flag.rsplit('.').next().unwrap_or(flag)
}

fn write(p: &Path, s: &str) -> Res<()> {
    fs::write(p, s).map_err(|e| format!("{}: {e}", p.display()))
}

pub fn cmd_new(a: &Args) -> Res<()> {
    let flag = a.flag_key()?;
    let squad = a.req("squad")?;
    let owner = a.req("owner")?;
    if !owner.contains('@') {
        return Err("--owner must be an email address".into());
    }
    let repo = a.repo()?;
    if !repo.join("features").join(squad).is_dir() {
        return Err(format!("unknown squad '{squad}': no features/{squad}/ directory"));
    }
    let project = a.opt("project");
    let team = a.opt("ld-team");
    if project.is_some() && team.is_none() {
        return Err("--ld-team is required with --project".into());
    }
    let slug = a.opt("slug").unwrap_or_else(|| slug_of(flag));
    let dir = repo.join("features").join(squad).join(slug);
    if dir.exists() {
        return Err(format!("{} already exists", dir.display()));
    }
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    let title = a.req("title")?;
    let mut feature = format!("title: {}\nsquad: {squad}\n", yaml_str(title));
    if let Some(t) = team {
        feature += &format!("launchdarkly_team: {}\n", yaml_str(t));
    }
    feature += &format!(
        "change_owner: {owner}\nowner: {owner}\nrollback_strategy: >\n  Toggle {flag} OFF in LaunchDarkly.\nblast_radius: >\n  Dark create; no production exposure.\ndescription: >\n  {}\n",
        a.req("description")?.replace('\n', " ")
    );

    let mut flag_yaml = String::new();
    if let Some(p) = project {
        flag_yaml += &format!("project: {p}\n");
    }
    flag_yaml += &format!("flag: {flag}\nname: {}\n", yaml_str(title));
    if a.opt("client-side").is_some() {
        flag_yaml += "client_side: true\n";
    }
    if a.opt("mobile-key").is_some() {
        flag_yaml += "mobile_key: true\n";
    }
    flag_yaml += "lower_environments:\n  enabled: true\nproduction_rollout: []\n";

    write(&dir.join("feature.yaml"), &feature)?;
    write(&dir.join("flag.yaml"), &flag_yaml)?;
    for doc in ["help.md", "release-notes.md"] {
        let tpl = repo.join("features/_template").join(doc);
        if tpl.is_file() {
            fs::copy(&tpl, dir.join(doc)).map_err(|e| e.to_string())?;
        }
    }
    println!("created {}", dir.display());
    println!("next: fill in help.md / release-notes.md, then `flagctl validate`");
    Ok(())
}

pub fn find_flag_yaml(root: &Path, flag: &str) -> Res<PathBuf> {
    let accepted = [format!("flag: {flag}"), format!("flag: \"{flag}\""), format!("flag: '{flag}'")];
    let mut stack = vec![root.join("features")];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).map_err(|e| e.to_string())?.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.file_name().is_some_and(|n| n == "flag.yaml")
                && fs::read_to_string(&p).is_ok_and(|t| t.lines().any(|l| accepted.iter().any(|a| l.trim_end() == a)))
            {
                return Ok(p);
            }
        }
    }
    Err(format!("no flag.yaml declares '{flag}'"))
}

/// Replaces the top-level `production_rollout:` key and its indented body.
fn replace_rollout(text: &str, new_block: &str) -> Res<String> {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines
        .iter()
        .position(|l| l.starts_with("production_rollout:"))
        .ok_or("flag.yaml has no top-level production_rollout")?;
    let end = lines[start + 1..]
        .iter()
        .position(|l| !l.is_empty() && !l.starts_with([' ', '\t']))
        .map_or(lines.len(), |i| start + 1 + i);
    let mut out: Vec<&str> = lines[..start].to_vec();
    out.extend(new_block.trim_end().lines());
    out.extend(&lines[end..]);
    Ok(out.join("\n") + "\n")
}

fn rollout_inputs(a: &Args) -> Res<String> {
    let start = a.req("start")?;
    if !valid_rfc3339_utc(start) {
        return Err("--start must look like 2027-01-20T16:00:00Z".into());
    }
    let steps = parse_steps(a.req("steps")?)?;
    let hours: u32 = a.opt("hours").unwrap_or("2").parse().map_err(|_| "bad --hours")?;
    let strategy = a.opt("strategy").unwrap_or("ld_hash");
    if !["ld_hash", "pos_region_gmv"].contains(&strategy) {
        return Err("--strategy must be ld_hash or pos_region_gmv".into());
    }
    if strategy == "pos_region_gmv" && a.opt("context-kind").is_some() {
        return Err("--context-kind is not allowed with pos_region_gmv".into());
    }
    Ok(rollout_block(start, &steps, hours, strategy, a.opt("context-kind")))
}

pub fn cmd_rollout(a: &Args, replace_existing: bool) -> Res<()> {
    let flag = a.flag_key()?;
    let block = rollout_inputs(a)?;
    let path = find_flag_yaml(&a.repo()?, flag)?;
    let text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let has_stages = !text.lines().any(|l| l.trim_end() == "production_rollout: []");
    if has_stages && !replace_existing {
        return Err(format!("{} already has production stages; use `flagctl edit`", path.display()));
    }
    if !has_stages && replace_existing {
        return Err("no production stages to edit; use `flagctl rollout`".into());
    }
    if has_stages {
        let old = read_rollout(&text);
        eprintln!(
            "replacing existing rollout: {}",
            old.map_or("unparsed stages".into(), |(s, p, h)| format!("start {s}, steps {p:?}, {h}h"))
        );
        eprintln!("this changes production: it needs squad/governance approval and a Risk Assessment");
    }
    write(&path, &replace_rollout(&text, &block)?)?;
    let (start, steps, hours) = read_rollout(&block).ok_or("internal: unreadable block")?;
    println!(
        "updated {}\n\n{RISK_SKELETON}\n{}",
        path.display(),
        schedule_table(flag, &start, &steps, hours)
    );
    Ok(())
}

pub fn cmd_rollback(a: &Args) -> Res<()> {
    let flag = a.flag_key()?;
    let path = find_flag_yaml(&a.repo()?, flag)?;
    let text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    if text.lines().any(|l| l.trim_end() == "production_rollout: []") {
        return Err("production_rollout is already empty".into());
    }
    write(&path, &replace_rollout(&text, "production_rollout: []")?)?;
    println!(
        "updated {}\n\nINCIDENT CHECKLIST (do these first, in LaunchDarkly, per your incident procedure)\n\
         1. Turn the production flag OFF.\n\
         2. Inspect ALL pending scheduled changes in that project's production environment;\n\
            a scheduled stage can turn the flag back ON. Cancel imminent managed and unmanaged changes.\n\
         3. Merge this manifest change so the reconciler does not recreate the schedules.\n\
         4. Verify every pending change is gone.\n\n\
         This PR changes production and needs squad/governance approval.\n\n\
         ## Risk Assessment\n\n- **Reason for rollback:** TODO\n- **Current exposure:** TODO\n- **Pending changes cancelled:** TODO\n- **Verification:** TODO",
        path.display()
    );
    Ok(())
}

pub fn cmd_validate(a: &Args) -> Res<()> {
    let repo = a.repo()?;
    if !repo.join("bin/reconciler").is_file() {
        run(&repo, "bolt", &["build"])?;
    }
    run(&repo, "./bin/reconciler", &["validate", "--root", "."])
}

fn run(dir: &Path, prog: &str, args: &[&str]) -> Res<()> {
    let st = Command::new(prog)
        .args(args)
        .current_dir(dir)
        .status()
        .map_err(|e| format!("{prog}: {e}"))?;
    if st.success() {
        Ok(())
    } else {
        Err(format!("{prog} {} failed", args.join(" ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_validation() {
        assert_eq!(parse_steps("1,5,100").unwrap(), vec![1, 5, 100]);
        assert!(parse_steps("5,5,100").is_err());
        assert!(parse_steps("1,50").is_err());
        assert!(parse_steps("0,100").is_err());
    }

    #[test]
    fn flag_keys() {
        assert!(valid_flag_key("pos.inventory.rapid-scan").is_ok());
        assert!(valid_flag_key("Pos.Bad").is_err());
        assert!(valid_flag_key(".x").is_err());
    }

    #[test]
    fn timestamps() {
        assert!(valid_rfc3339_utc("2027-01-20T16:00:00Z"));
        assert!(!valid_rfc3339_utc("2027-01-20 16:00"));
    }

    #[test]
    fn block_roundtrip() {
        let b = rollout_block("2027-01-20T16:00:00Z", &[10, 100], 2, "ld_hash", Some("tenant"));
        assert!(b.contains("context_kind: \"tenant\""));
        assert_eq!(read_rollout(&b), Some(("2027-01-20T16:00:00Z".into(), vec![10, 100], 2)));
    }

    #[test]
    fn replaces_only_the_rollout_block() {
        let text = "flag: a.b\nproduction_rollout:\n  - stage: x\n    start_at: \"t\"\n\narchived: false\n";
        let out = replace_rollout(text, "production_rollout: []").unwrap();
        assert_eq!(out, "flag: a.b\nproduction_rollout: []\narchived: false\n");
    }

    #[test]
    fn replaces_trailing_block() {
        let out = replace_rollout(
            "flag: a\nproduction_rollout: []\n",
            &rollout_block("2027-01-20T16:00:00Z", &[100], 1, "ld_hash", None),
        )
        .unwrap();
        assert!(out.starts_with("flag: a\nproduction_rollout:\n  - stage"));
    }
}
