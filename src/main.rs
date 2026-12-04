use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{exit, Command};

const USAGE: &str = "flagctl <command>

  new <flag-key> --squad S --owner EMAIL --title T --description D
        [--slug S] [--project P] [--ld-team K] [--client-side] [--mobile-key] [--repo PATH]
  rollout <flag-key> --start RFC3339Z --steps 1,5,25,100
        [--hours N] [--strategy ld_hash|pos_region_gmv] [--context-kind K] [--repo PATH]
  validate [--repo PATH]";

type Res<T> = Result<T, String>;

struct Args {
    pos: Vec<String>,
    opts: HashMap<String, String>,
}

const BOOL_FLAGS: [&str; 2] = ["client-side", "mobile-key"];

fn parse(raw: &[String]) -> Res<Args> {
    let mut a = Args { pos: vec![], opts: HashMap::new() };
    let mut it = raw.iter();
    while let Some(x) = it.next() {
        if let Some(name) = x.strip_prefix("--") {
            if BOOL_FLAGS.contains(&name) {
                a.opts.insert(name.into(), "true".into());
            } else {
                let v = it.next().ok_or(format!("--{name} needs a value"))?;
                a.opts.insert(name.into(), v.clone());
            }
        } else {
            a.pos.push(x.clone());
        }
    }
    Ok(a)
}

impl Args {
    fn req(&self, k: &str) -> Res<&str> {
        self.opts.get(k).map(String::as_str).ok_or(format!("missing --{k}"))
    }
    fn opt(&self, k: &str) -> Option<&str> {
        self.opts.get(k).map(String::as_str)
    }
    fn flag_key(&self) -> Res<&str> {
        let k = self.pos.first().ok_or("missing <flag-key>")?;
        valid_flag_key(k)?;
        Ok(k)
    }
    fn repo(&self) -> Res<PathBuf> {
        let p = self
            .opt("repo")
            .map(PathBuf::from)
            .or_else(|| env::var("ENG_GTM_DIR").ok().map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("."));
        if p.join("features").is_dir() {
            Ok(p)
        } else {
            Err(format!("{} has no features/ directory; use --repo", p.display()))
        }
    }
}

fn valid_flag_key(k: &str) -> Res<()> {
    let ok = !k.is_empty()
        && k.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-')
        && !k.starts_with(['.', '-'])
        && !k.ends_with(['.', '-']);
    if ok { Ok(()) } else { Err(format!("invalid flag key '{k}' (lowercase, dot/hyphen separated)")) }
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
        && b[4] == b'-' && b[7] == b'-' && b[10] == b'T' && b[13] == b':' && b[16] == b':'
        && s.chars().enumerate().all(|(i, c)| matches!(i, 4 | 7 | 10 | 13 | 16 | 19) || c.is_ascii_digit())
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

fn pr_body(flag: &str, start: &str, steps: &[u32], hours: u32) -> String {
    let mut s = format!(
        "## Risk Assessment\n\n- **Blast radius:** TODO\n- **Rollback:** TODO\n- **Detection:** TODO\n- **Dependencies:** TODO\n\n### Rollout schedule: `{flag}`\n\n| Step | Percent | Time (UTC) |\n|---|---|---|\n"
    );
    for (i, p) in steps.iter().enumerate() {
        let when = if i == 0 { start.to_string() } else { format!("{start} + {}h", i as u32 * hours) };
        s += &format!("| {} | {p}% | {when} |\n", i + 1);
    }
    s + "\nReplace times with a trusted reconciler dry run before requesting review.\n"
}

fn slug_of(flag: &str) -> &str {
    flag.rsplit('.').next().unwrap_or(flag)
}

fn cmd_new(a: &Args) -> Res<()> {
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
    let mut feature = format!(
        "title: {}\nsquad: {squad}\n",
        yaml_str(title)
    );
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

fn write(p: &Path, s: &str) -> Res<()> {
    fs::write(p, s).map_err(|e| format!("{}: {e}", p.display()))
}

fn find_flag_yaml(root: &Path, flag: &str) -> Res<PathBuf> {
    let needle = format!("flag: {flag}");
    let mut stack = vec![root.join("features")];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).map_err(|e| e.to_string())?.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.file_name().is_some_and(|n| n == "flag.yaml")
                && fs::read_to_string(&p).is_ok_and(|t| t.lines().any(|l| l.trim_end() == needle))
            {
                return Ok(p);
            }
        }
    }
    Err(format!("no flag.yaml declares '{flag}'"))
}

fn cmd_rollout(a: &Args) -> Res<()> {
    let flag = a.flag_key()?;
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
    let path = find_flag_yaml(&a.repo()?, flag)?;
    let text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let empty = "production_rollout: []";
    if !text.lines().any(|l| l.trim_end() == empty) {
        return Err(format!("{} already has production stages; edit by hand", path.display()));
    }
    let block = rollout_block(start, &steps, hours, strategy, a.opt("context-kind"));
    let out: Vec<&str> = text.lines().map(|l| if l.trim_end() == empty { block.trim_end() } else { l }).collect();
    write(&path, &(out.join("\n") + "\n"))?;
    println!("updated {}\n\n{}", path.display(), pr_body(flag, start, &steps, hours));
    Ok(())
}

fn cmd_validate(a: &Args) -> Res<()> {
    let repo = a.repo()?;
    if !repo.join("bin/reconciler").is_file() {
        run(&repo, "bolt", &["build"])?;
    }
    run(&repo, "./bin/reconciler", &["validate", "--root", "."])
}

fn run(dir: &Path, prog: &str, args: &[&str]) -> Res<()> {
    let st = Command::new(prog).args(args).current_dir(dir).status().map_err(|e| format!("{prog}: {e}"))?;
    if st.success() { Ok(()) } else { Err(format!("{prog} {} failed", args.join(" "))) }
}

fn main() {
    let raw: Vec<String> = env::args().skip(1).collect();
    let result = match raw.first().map(String::as_str) {
        Some(cmd @ ("new" | "rollout" | "validate")) => parse(&raw[1..]).and_then(|a| match cmd {
            "new" => cmd_new(&a),
            "rollout" => cmd_rollout(&a),
            _ => cmd_validate(&a),
        }),
        _ => Err(USAGE.into()),
    };
    if let Err(e) = result {
        eprintln!("error: {e}");
        exit(1);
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
    fn block_shape() {
        let b = rollout_block("2027-01-20T16:00:00Z", &[10, 100], 2, "ld_hash", Some("tenant"));
        assert!(b.contains("context_kind: \"tenant\""));
        assert!(b.contains("- percent: 100"));
    }
}
