use crate::{Args, Res};
use serde_json::{json, Map, Value};
use std::io::{Read, Write};
use std::process::{Command, Stdio};

const MAX_RESPONSE: u64 = 8 * 1024 * 1024;

fn valid_key(value: &str) -> bool {
    !value.is_empty() && value.len() <= 256 && value.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

fn curl_config(project: &str, flag: &str, environment: Option<&str>, token: &str) -> String {
    let query = environment.map_or(String::new(), |e| format!("?env={e}"));
    let token = token.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        "url = \"https://app.launchdarkly.com/api/v2/flags/{project}/{flag}{query}\"\n\
         request = \"GET\"\nheader = \"Authorization: {token}\"\n\
         header = \"Accept: application/json\"\nproto = \"=https\"\n\
         tlsv1.2\nconnect-timeout = 10\nmax-time = 30\nmax-redirs = 0\n\
         silent\nwrite-out = \"\\n%{{http_code}}\"\n"
    )
}

fn decode_response(bytes: &[u8]) -> Res<Value> {
    let text = std::str::from_utf8(bytes).map_err(|_| "LaunchDarkly returned invalid UTF-8")?;
    let (body, status) = text.rsplit_once('\n').ok_or("missing LaunchDarkly HTTP status")?;
    let status: u16 = status.trim().parse().map_err(|_| "invalid LaunchDarkly HTTP status")?;
    match status {
        200 => serde_json::from_str(body).map_err(|_| "LaunchDarkly returned invalid JSON".into()),
        401 => Err("LaunchDarkly rejected LD_ACCESS_TOKEN; no live status verified".into()),
        403 => Err("LaunchDarkly denied read access; check the token's project/flag permissions".into()),
        404 => Err("flag or project not found in LaunchDarkly (or not visible to this token); check --project and the flag key".into()),
        429 => Err("LaunchDarkly rate limited the request; try again later".into()),
        300..=399 => Err("LaunchDarkly redirect refused; no live status verified".into()),
        _ => Err(format!("LaunchDarkly returned HTTP {status}; no live status verified")),
    }
}

fn fetch(project: &str, flag: &str, environment: Option<&str>, token: &str) -> Res<Value> {
    let mut child = Command::new("curl")
        .args(["-q", "-K", "-"])
        .env_remove("LD_ACCESS_TOKEN")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "could not start curl; install curl to use verify")?;
    let result = (|| {
        child
            .stdin
            .take()
            .ok_or("curl stdin unavailable")?
            .write_all(curl_config(project, flag, environment, token).as_bytes())
            .map_err(|_| "could not send request configuration to curl")?;
        let mut bytes = Vec::new();
        child
            .stdout
            .take()
            .ok_or("curl stdout unavailable")?
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "could not read the LaunchDarkly response")?;
        if bytes.len() as u64 > MAX_RESPONSE {
            return Err("LaunchDarkly response exceeded 8 MiB; select one --env".into());
        }
        if !child.wait().map_err(|_| "could not wait for curl")?.success() {
            return Err("LaunchDarkly request failed or timed out; no live status verified".into());
        }
        decode_response(&bytes)
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn array_len(value: &Value, field: &str) -> Res<usize> {
    value[field]
        .as_array()
        .map(Vec::len)
        .ok_or_else(|| format!("invalid LaunchDarkly response: {field}"))
}

fn target_count(value: &Value, field: &str) -> Res<usize> {
    value[field]
        .as_array()
        .ok_or_else(|| format!("invalid LaunchDarkly response: {field}"))?
        .iter()
        .try_fold(0, |count, target| Ok(count + array_len(target, "values")?))
}

fn index(value: &Value, variations: &[Value]) -> Res<Value> {
    let i = value.as_u64().ok_or("invalid LaunchDarkly variation index")?;
    if i >= variations.len() as u64 {
        return Err("LaunchDarkly variation index is out of range".into());
    }
    Ok(json!(i))
}

fn fallthrough(value: &Value, variations: &[Value]) -> Res<Value> {
    if let Some(i) = value.get("variation").filter(|i| !i.is_null()) {
        return Ok(json!({"variation": index(i, variations)?}));
    }
    let weights = value["rollout"]["variations"]
        .as_array()
        .ok_or("missing LaunchDarkly fallthrough")?;
    let mut total = 0;
    let mut result = Vec::new();
    for weight in weights {
        let n = weight["weight"]
            .as_u64()
            .filter(|n| *n <= 100_000)
            .ok_or("invalid LaunchDarkly rollout weight")?;
        total += n;
        result.push(json!({"variation": index(&weight["variation"], variations)?, "weight": n}));
    }
    if total != 100_000 {
        return Err("LaunchDarkly rollout weights do not total 100%".into());
    }
    Ok(json!({"rollout": result}))
}

fn snapshot(value: &Value, project: &str, flag: &str, selected: Option<&str>) -> Res<Value> {
    if value["key"].as_str() != Some(flag) {
        return Err("LaunchDarkly response did not match the requested flag".into());
    }
    let variations = value["variations"]
        .as_array()
        .filter(|v| !v.is_empty())
        .ok_or("missing LaunchDarkly variations")?;
    if variations.iter().any(|v| v.get("value").is_none()) {
        return Err("missing LaunchDarkly variation value".into());
    }
    let environments = value["environments"].as_object().ok_or("missing LaunchDarkly environments")?;
    if selected.is_some_and(|e| !environments.contains_key(e)) {
        return Err("requested --env is not present or visible in the LaunchDarkly response".into());
    }
    let mut states = Map::new();
    for (name, state) in environments {
        if selected.is_some_and(|e| e != name) {
            continue;
        }
        if !valid_key(name) {
            return Err("invalid environment key in LaunchDarkly response".into());
        }
        let on = state["on"].as_bool().ok_or("missing LaunchDarkly targeting on/off state")?;
        let off = match state.get("offVariation") {
            Some(Value::Null) | None => Value::Null,
            Some(i) => index(i, variations)?,
        };
        states.insert(
            name.clone(),
            json!({
                "on": on,
                "fallthrough": fallthrough(&state["fallthrough"], variations)?,
                "offVariation": off,
                "ruleCount": array_len(state, "rules")?,
                "userTargetCount": target_count(state, "targets")?,
                "contextTargetCount": match state.get("contextTargets") {
                    None => 0,
                    Some(_) => target_count(state, "contextTargets")?,
                },
                "prerequisiteCount": array_len(state, "prerequisites")?,
            }),
        );
    }
    if states.is_empty() {
        return Err("no environments are visible; no live status verified".into());
    }
    Ok(json!({
        "source": "launchdarkly",
        "project": project,
        "key": flag,
        "archived": value["archived"].as_bool().ok_or("missing LaunchDarkly archived state")?,
        "clientSideAvailability": {
            "usingEnvironmentId": value.pointer("/clientSideAvailability/usingEnvironmentId").and_then(Value::as_bool),
            "usingMobileKey": value.pointer("/clientSideAvailability/usingMobileKey").and_then(Value::as_bool),
        },
        "variations": variations.iter().map(|v| v["value"].clone()).collect::<Vec<_>>(),
        "environments": states,
    }))
}

fn serving(value: &Value) -> String {
    if value.is_null() {
        "SDK fallback".into()
    } else if let Some(i) = value.as_u64().or_else(|| value["variation"].as_u64()) {
        format!("variation {i}")
    } else {
        let weights = value["rollout"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|w| format!("v{}={}%", w["variation"], w["weight"].as_f64().unwrap_or(0.0) / 1000.0))
            .collect::<Vec<_>>()
            .join(", ");
        format!("rollout [{weights}]")
    }
}

fn render(value: &Value) -> String {
    let mut out = format!(
        "LaunchDarkly LIVE: {} (project {})\narchived: {}\n",
        value["key"].as_str().unwrap_or_default(),
        value["project"].as_str().unwrap_or_default(),
        value["archived"]
    );
    out += &format!(
        "SDK browser: {}, mobile: {} (null = unknown)\n",
        value["clientSideAvailability"]["usingEnvironmentId"], value["clientSideAvailability"]["usingMobileKey"]
    );
    for (name, state) in value["environments"].as_object().into_iter().flatten() {
        out += &format!(
            "{name}: targeting {} | default {} | off {} | rules {} | user targets {} | context targets {} | prerequisites {}\n",
            if state["on"] == true { "ON" } else { "OFF" },
            serving(&state["fallthrough"]),
            serving(&state["offVariation"]),
            state["ruleCount"],
            state["userTargetCount"],
            state["contextTargetCount"],
            state["prerequisiteCount"]
        );
    }
    let values = value["variations"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(i, v)| {
            let display = match v {
                Value::Bool(_) | Value::Number(_) | Value::Null => v.to_string(),
                Value::String(_) => "(string; use --json)".into(),
                _ => "(JSON; use --json)".into(),
            };
            format!("{i}={display}")
        })
        .collect::<Vec<_>>()
        .join(", ");
    out += &format!("variations: {values}\nConfiguration snapshot only: ON enables targeting, not necessarily true for everyone. No per-context SDK evaluation or scheduled-change audit.\n");
    out
}

pub fn cmd_verify(args: &Args) -> Res<()> {
    if args.pos.len() != 1 {
        return Err("verify needs one <flag-key>; use --project P [--env E] [--expect on|off] [--json]".into());
    }
    for option in args.opts.keys() {
        if !["project", "env", "expect", "json"].contains(&option.as_str()) {
            return Err(format!("unknown verify option --{option}"));
        }
    }
    let flag = &args.pos[0];
    let project = args.opt("project").unwrap_or("default");
    let environment = args.opt("env");
    if !valid_key(flag) || !valid_key(project) || environment.is_some_and(|e| !valid_key(e)) {
        return Err("flag, project and environment keys must be 1-256 ASCII letters, digits, dots, underscores or hyphens".into());
    }
    let expected = match args.opt("expect") {
        None => None,
        Some("on") => Some(true),
        Some("off") => Some(false),
        Some(_) => return Err("--expect must be on or off (the targeting toggle, not a served variation)".into()),
    };
    if expected.is_some() && environment.is_none() {
        return Err("--expect requires an explicit --env".into());
    }
    let token = std::env::var("LD_ACCESS_TOKEN").map_err(|_| "set LD_ACCESS_TOKEN to a LaunchDarkly API token with flag read access")?;
    if token.trim().is_empty() || token.chars().any(char::is_control) {
        return Err("LD_ACCESS_TOKEN must be a non-empty, single-line API token".into());
    }
    let value = snapshot(&fetch(project, flag, environment, &token)?, project, flag, environment)?;
    let output = if args.opt("json").is_some() {
        serde_json::to_string_pretty(&value).map_err(|_| "could not format live status")? + "\n"
    } else {
        render(&value)
    };
    print!("{}", output.replace(&token, "[REDACTED]"));
    if let (Some(want), Some(name)) = (expected, environment) {
        if value["environments"][name]["on"] != want {
            return Err(format!(
                "live targeting in {name} did not match --expect {}; no flag was changed",
                if want { "on" } else { "off" }
            ));
        }
    }
    Ok(())
}
