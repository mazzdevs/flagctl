mod judge;
mod lint;
mod live;
mod manifest;
mod pr;

use std::collections::HashMap;
use std::env;
use std::path::PathBuf;
use std::process::exit;

const USAGE: &str = "flagctl <command>

  new <flag-key> --squad S --owner EMAIL --title T --description D
        [--slug S] [--project P] [--ld-team K] [--client-side] [--mobile-key] [--repo PATH]
  rollout <flag-key> --start RFC3339Z --steps 1,5,25,100 [rollout options]   (fills an empty rollout)
  edit <flag-key>    --start RFC3339Z --steps 1,5,25,100 [rollout options]   (replaces existing stages)
        rollout options: [--hours N] [--strategy ld_hash|pos_region_gmv] [--context-kind K] [--repo PATH]
  rollback <flag-key> [--repo PATH]           (clears production_rollout, prints incident checklist)
  pr <flag-key> [--risk-file F] [--base B] [--draft] [--min-score N] [--skip-judge] [--repo PATH]
  lint <flag-key> [--repo PATH]      (YAML comments hidden inside block scalars; also run by pr)
  validate [--repo PATH]
  verify <flag-key> [--project P] [--env E] [--expect on|off] [--json]
        reads LIVE LaunchDarkly; status is an alias; --expect checks targeting, not SDK evaluation
  judge [--file F | --pr N | --flag KEY | (stdin)] [--checks F] [--model M]
        [--min-score N] [--json] [--repo PATH]";

pub type Res<T> = Result<T, String>;

pub struct Args {
    pub pos: Vec<String>,
    pub opts: HashMap<String, String>,
}

const BOOL_FLAGS: [&str; 5] = ["client-side", "mobile-key", "draft", "json", "skip-judge"];

fn parse(raw: &[String]) -> Res<Args> {
    let mut a = Args {
        pos: vec![],
        opts: HashMap::new(),
    };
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
    pub fn req(&self, k: &str) -> Res<&str> {
        self.opts.get(k).map(String::as_str).ok_or(format!("missing --{k}"))
    }
    pub fn opt(&self, k: &str) -> Option<&str> {
        self.opts.get(k).map(String::as_str)
    }
    pub fn flag_key(&self) -> Res<&str> {
        let k = self.pos.first().ok_or("missing <flag-key>")?;
        manifest::valid_flag_key(k)?;
        Ok(k)
    }
    pub fn repo(&self) -> Res<PathBuf> {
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

fn main() {
    let raw: Vec<String> = env::args().skip(1).collect();
    if raw.first().is_some_and(|s| matches!(s.as_str(), "--help" | "-h"))
        || (raw.len() == 2 && matches!(raw[0].as_str(), "verify" | "status") && matches!(raw[1].as_str(), "--help" | "-h"))
    {
        println!("{USAGE}");
        return;
    }
    let result = match raw.first().map(String::as_str) {
        Some(cmd @ ("new" | "rollout" | "edit" | "rollback" | "pr" | "validate" | "judge" | "lint" | "verify" | "status")) => {
            parse(&raw[1..]).and_then(|a| match cmd {
                "new" => manifest::cmd_new(&a),
                "rollout" => manifest::cmd_rollout(&a, false),
                "edit" => manifest::cmd_rollout(&a, true),
                "rollback" => manifest::cmd_rollback(&a),
                "pr" => pr::cmd_pr(&a),
                "lint" => lint::cmd_lint(&a),
                "validate" => manifest::cmd_validate(&a),
                "verify" | "status" => live::cmd_verify(&a),
                _ => judge::cmd_judge(&a),
            })
        }
        _ => Err(USAGE.into()),
    };
    match result {
        Ok(()) => {}
        Err(e) => {
            eprintln!("error: {e}");
            exit(1);
        }
    }
}
