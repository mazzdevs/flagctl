#![cfg(unix)]

use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

static NEXT: AtomicU32 = AtomicU32::new(0);
const TOKEN: &str = "api-offline-fixture-token";

struct Fixture(PathBuf);

impl Fixture {
    fn new(body: &[u8], status: u16) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "flagctl-verify-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        let mut response = body.to_vec();
        response.extend_from_slice(format!("\n{status}").as_bytes());
        fs::write(dir.join("response"), response).unwrap();
        fs::write(dir.join("curl"), "#!/bin/sh\numask 077\nprintf '%s\\n' \"$@\" > \"$HOME/args\"\ncat > \"$HOME/config\"\ncat \"$HOME/response\"\nexit \"${MOCK_EXIT:-0}\"\n").unwrap();
        fs::set_permissions(dir.join("curl"), fs::Permissions::from_mode(0o700)).unwrap();
        Self(dir)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_flagctl"));
        command
            .args(args)
            .current_dir(&self.0)
            .env_clear()
            .env("HOME", &self.0)
            .env("TMPDIR", &self.0)
            .env("PATH", format!("{}:/usr/bin:/bin", self.0.display()))
            .env("LD_ACCESS_TOKEN", TOKEN);
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn config(&self) -> String {
        fs::read_to_string(self.0.join("config")).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn flag() -> Value {
    let environment = json!({
        "on": true, "fallthrough": {"variation": 0}, "offVariation": 1,
        "rules": [{"clauses": [{"values": ["private-email@example.invalid"]}]}],
        "targets": [{"values": ["private-user-id"], "variation": 1}],
        "contextTargets": [{"values": ["private-org-id"], "contextKind": "org", "variation": 1}],
        "prerequisites": [{"key": "private-prerequisite", "variation": 0}]
    });
    json!({"key": "Legacy_Flag", "archived": false,
        "variations": [{"value": false}, {"value": true}],
        "clientSideAvailability": {"usingEnvironmentId": true, "usingMobileKey": false},
        "environments": {"production": environment, "test": environment}})
}

fn fixture(value: &Value) -> Fixture {
    Fixture::new(value.to_string().as_bytes(), 200)
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}
fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

fn private_values_absent(output: &Output) {
    let combined = stdout(output) + &stderr(output);
    for private in [
        TOKEN,
        "private-user-id",
        "private-org-id",
        "private-email@example.invalid",
        "private-prerequisite",
    ] {
        assert!(!combined.contains(private), "private value leaked");
    }
}

#[test]
fn help_needs_no_token_or_checkout() {
    for args in [["verify", "--help"], ["status", "-h"]] {
        let f = fixture(&flag());
        let out = f.command(&args).env_remove("LD_ACCESS_TOKEN").output().unwrap();
        assert!(out.status.success());
        assert!(stdout(&out).contains("reads LIVE LaunchDarkly"));
        assert!(!f.0.join("config").exists());
    }
}

#[test]
fn verify_reads_live_state_without_a_repo_and_accepts_legacy_keys() {
    let f = fixture(&flag());
    let out = f.run(&["verify", "Legacy_Flag"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("LaunchDarkly LIVE: Legacy_Flag (project default)"));
    assert!(text.contains("production: targeting ON | default variation 0 | off variation 1"));
    assert!(text.contains("test: targeting ON"));
    assert!(text.contains("rules 1 | user targets 1 | context targets 1 | prerequisites 1"));
    assert!(text.contains("0=false, 1=true"));
    assert!(text.contains("not necessarily true for everyone"));
    private_values_absent(&out);
    let config = f.config();
    assert!(config.contains("request = \"GET\""));
    assert!(config.contains("/api/v2/flags/default/Legacy_Flag\""));
    assert!(config.contains(&format!("Authorization: {TOKEN}")));
    assert!(config.contains("proto = \"=https\""));
    assert!(config.contains("connect-timeout = 10"));
    assert!(config.contains("max-time = 30"));
    assert!(!config.contains("location"));
    let argv = fs::read_to_string(f.0.join("args")).unwrap();
    assert_eq!(argv, "-q\n-K\n-\n");
    assert!(!argv.contains(TOKEN));
}

#[test]
fn status_alias_json_selects_the_environment_and_checks_targeting_not_variation() {
    let f = fixture(&flag());
    let out = f.run(&[
        "status",
        "Legacy_Flag",
        "--project",
        "other-project",
        "--env",
        "production",
        "--expect",
        "on",
        "--json",
    ]);
    assert!(out.status.success(), "{}", stderr(&out));
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["source"], "launchdarkly");
    assert_eq!(value["environments"].as_object().unwrap().len(), 1);
    assert_eq!(value["environments"]["production"]["on"], true);
    assert_eq!(value["environments"]["production"]["fallthrough"]["variation"], 0);
    assert_eq!(value["variations"][0], false);
    assert!(f.config().contains("/flags/other-project/Legacy_Flag?env=production"));
    private_values_absent(&out);
}

#[test]
fn expected_state_mismatch_fails_without_changing_the_flag() {
    let f = fixture(&flag());
    let out = f.run(&["verify", "Legacy_Flag", "--env", "production", "--expect", "off", "--json"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("did not match --expect off; no flag was changed"));
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["environments"]["production"]["on"],
        true
    );
    assert!(f.config().contains("request = \"GET\""));
}

#[test]
fn off_and_percentage_rollout_and_sdk_fallback_are_reported() {
    let mut value = flag();
    value["environments"]["production"]["on"] = json!(false);
    value["environments"]["production"]["offVariation"] = Value::Null;
    value["environments"]["production"]["fallthrough"] =
        json!({"variation": null, "rollout": {"variations": [{"variation": 0, "weight": 25000}, {"variation": 1, "weight": 75000}]}});
    let f = fixture(&value);
    let out = f.run(&["verify", "Legacy_Flag", "--env", "production", "--expect", "off"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("targeting OFF | default rollout [v0=25%, v1=75%] | off SDK fallback"));
}

#[test]
fn http_and_network_errors_never_become_a_successful_off_state() {
    for (status, message) in [
        (401, "rejected LD_ACCESS_TOKEN"),
        (403, "denied read access"),
        (404, "not found"),
        (429, "rate limited"),
        (503, "HTTP 503"),
        (302, "redirect refused"),
    ] {
        let f = Fixture::new(format!("{{\"message\":\"{TOKEN}\"}}").as_bytes(), status);
        let out = f.run(&["verify", "Legacy_Flag", "--json"]);
        assert!(!out.status.success(), "{status}");
        assert!(out.stdout.is_empty());
        assert!(stderr(&out).contains(message), "{status}: {}", stderr(&out));
        private_values_absent(&out);
    }
    let f = fixture(&flag());
    let out = f.command(&["verify", "Legacy_Flag"]).env("MOCK_EXIT", "28").output().unwrap();
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    assert!(stderr(&out).contains("failed or timed out"));
}

#[test]
fn malformed_or_incomplete_responses_are_not_verified() {
    let mut cases = Vec::new();
    cases.push(json!({"message": TOKEN}));
    let mut value = flag();
    value["key"] = json!("different");
    cases.push(value);
    let mut value = flag();
    value["environments"]["production"]["on"] = Value::Null;
    cases.push(value);
    let mut value = flag();
    value["environments"]["production"]["offVariation"] = json!(99);
    cases.push(value);
    let mut value = flag();
    value["environments"]["production"]["fallthrough"] = Value::Null;
    cases.push(value);
    let mut value = flag();
    value["environments"] = json!({});
    cases.push(value);
    for value in cases {
        let f = fixture(&value);
        let out = f.run(&["verify", "Legacy_Flag"]);
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        private_values_absent(&out);
    }
    let f = Fixture::new(b"not json", 200);
    assert!(!f.run(&["verify", "Legacy_Flag"]).status.success());
    let f = fixture(&flag());
    let out = f.run(&["verify", "Legacy_Flag", "--env", "absent"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("not present or visible"));
}

#[test]
fn invalid_inputs_and_missing_token_stop_before_curl() {
    for args in [
        vec!["verify", "Legacy_Flag", "--expect", "on"],
        vec!["verify", "Legacy_Flag", "--env", "production", "--expect", "true"],
        vec!["verify", "../flag"],
        vec!["verify", "Legacy_Flag", "--project", "bad/project"],
        vec!["verify", "Legacy_Flag", "--env", "x&evil=1"],
        vec!["verify", "Legacy_Flag", "--repo", "."],
        vec!["verify", "Legacy_Flag", "extra"],
    ] {
        let f = fixture(&flag());
        let out = f.run(&args);
        assert!(!out.status.success(), "{args:?}");
        assert!(!f.0.join("config").exists());
    }
    for token in [None, Some(""), Some("bad\nheader")] {
        let f = fixture(&flag());
        let mut command = f.command(&["verify", "Legacy_Flag"]);
        if let Some(token) = token {
            command.env("LD_ACCESS_TOKEN", token);
        } else {
            command.env_remove("LD_ACCESS_TOKEN");
        }
        assert!(!command.output().unwrap().status.success());
        assert!(!f.0.join("config").exists());
    }
}

#[test]
fn token_echo_and_oversized_response_are_safe() {
    let mut value = flag();
    value["variations"][0]["value"] = json!(TOKEN);
    let f = fixture(&value);
    let out = f.run(&["verify", "Legacy_Flag", "--json"]);
    assert!(out.status.success());
    private_values_absent(&out);
    let f = Fixture::new(&vec![b'x'; 8 * 1024 * 1024 + 1], 200);
    let out = f.run(&["verify", "Legacy_Flag"]);
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    assert!(stderr(&out).contains("exceeded 8 MiB"));
}
