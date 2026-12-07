# flagctl

A small Rust CLI (one dependency, `serde_json`) that scaffolds and manages feature-flag
manifests in an `eng-gtm` checkout and verifies their live LaunchDarkly state.
Manifest commands edit local files; `verify` only reads LaunchDarkly and never
changes flags. It shells out to `git` and `gh` (for `pr` and `judge --pr`) and to
`curl` (for `judge` and `verify`). It embeds no organization data, credentials, or tokens:
templates and the squad list are read from your checkout at runtime.

## How the eng-gtm process works

Feature flags are managed **declaratively through Git**, not by clicking in
LaunchDarkly (LD) or filing change tickets. GitHub is the intermediary:

```
engineer / agent ──flagctl──▶ manifest files ──PR──▶ eng-gtm repo (GitHub)
                                                         │ review + governance gate
                                                         ▼ merge
                                          reconciler (CI) ──▶ LaunchDarkly
                                                         (creates flag, enables
                                                          lower envs, registers
                                                          scheduled changes)
```

- Each flag is one directory: `features/<squad>/<slug>/` with `feature.yaml`
  (owner, squad, rollback strategy, blast radius, description) and `flag.yaml`
  (flag key, lower environments, `production_rollout` stages), plus
  `help.md` / `release-notes.md`.
- **The merged manifest is the source of truth and the change record.** The
  reconciler turns merged manifests into LD changes on merge and on a schedule.
  Scheduled production stages become LD *Scheduled Changes*, so LD executes them
  at the declared times; CI does not need to stay running.
- **Never edit these flags directly in LaunchDarkly.** Manual changes drift from
  the manifest and can be reverted or flagged by the reconciler. The one
  exception is an incident kill switch (see [Rollback](#rollback)).
- A **governance gate** on every PR classifies the change and routes approval:
  the owning squad's review group in normal windows, the focus owners during a
  change-focus window, and executive owners during a freeze. Any PR that changes
  what production serves, including a rollback or exposure reduction, needs
  human approval and a `## Risk Assessment` in the PR body.

### Two PR shapes

| | PR 1: dark create | PR 2: production rollout |
|---|---|---|
| Content | `production_rollout: []`, lower environments on | adds `production_rollout` stages |
| Result on merge | flag exists, OFF in production, ON in lower envs | stages registered as scheduled changes |
| Approval | an eligible brand-new flag can be bot-approved | squad review + `## Risk Assessment` |

You can also create the flag with its rollout in a single PR when the plan is
already known. Use PR 1 to ship code behind a flag immediately and decide the
rollout later.

SDK availability is set on the flag: `client_side: true` for browser/React
apps, `mobile_key: true` for mobile/kiosk, both for omnichannel, neither for
backend-only. Set it in PR 1; adding it to a live flag later needs approval.

Projects other than `default` (for example a developer-tooling project) need
`project:` in `flag.yaml` and `launchdarkly_team:` in `feature.yaml`, use their
own environments, and do not get the dark-create approval shortcut.

## Install

Download a prebuilt binary (Linux x86_64/aarch64, macOS arm64) from the
[latest release](https://github.com/mazzdevs/flagctl/releases/latest), or build
from source (needs Rust and `curl`; the only crate dependency is `serde_json`):

```sh
cargo build --release   # binary: target/release/flagctl
```

## Instructions for a Flux agent

You run in a Flux instance with `git` and an authenticated `gh`. Do not print or
look for tokens; `gh` and `git` authenticate themselves.

1. **Get the checkout.** Clone the `eng-gtm` repo into the workspace if it is
   missing, and create a feature branch from the default branch (never commit to
   the default branch; use a branch prefix such as `pida/`).
2. **Pick the squad** by the business capability being changed, not the UI
   surface. List valid squads with `ls features/` and read `features/README.md`
   for prefixes and routing. Ask the user if ownership is unclear. Do not use
   legacy or unstaffed squad directories.
3. **PR 1, dark create:**
   ```sh
   flagctl new <squad-prefix>.<feature>.<name> \
     --squad <squad> --owner <user-email> \
     --title "<Title>" --description "<what and why>" \
     [--client-side] [--mobile-key] \
     [--project <p> --ld-team <team-key>] --repo <path-to-eng-gtm>
   ```
   Fill in `rollback_strategy` and `blast_radius` in `feature.yaml`, replace the
   copied `help.md` / `release-notes.md` templates with real content (or set a
   substantive `docs_exempt`), then run `flagctl validate --repo <path>`.
   Commit, push, and open the PR with `gh pr create`.
4. **PR 2, production rollout** (when the user is ready for customers):
   ```sh
   flagctl rollout <flag-key> --start <future-UTC-RFC3339> \
     --steps 1,5,25,50,100 --hours 2 \
     [--strategy ld_hash|pos_region_gmv] [--context-kind <kind>] --repo <path>
   ```
   Paste the printed `## Risk Assessment` skeleton into the PR body and replace
   every TODO with real, verified content. Replace table times with a reconciler
   dry run; do not guess. Then `flagctl validate`, commit, push, open the PR.
   Open the PR with `flagctl pr <flag-key> [--risk-file risk.md]` (it creates a
   `pida/…` branch if you are on a default branch, commits only the feature
   directory, pushes, and runs `gh pr create`). Rollout PRs are refused unless
   `--risk-file` holds a `## Risk Assessment` with no `TODO` left in it, and the
   schedule table is appended automatically.
5. **Wait for the gate and human approval.** Do not merge around the governance
   gate or request bypasses. After merge, the reconciler applies the change to
   LD. Check the reconciler CI run, then verify the actual LD state with
   `flagctl verify <flag-key> --env production` (add `--project` outside `default`).
6. **Application code** stays in its own repo and reads the flag by key. Land it
   behind the flag after PR 1 merges.

`rollout` only fills an empty `production_rollout: []`. `edit` replaces existing
stages with a single regenerated ramp (it prints what it replaced); for
multi-stage plans, edit `flag.yaml` by hand. Either way it is a production
change that needs approval and a Risk Assessment.

### Verify a flag that actually exists in LaunchDarkly

`verify` (alias `status`) reads the live flag directly, including flags that have
no local manifest. It works from any directory; no `eng-gtm` checkout is needed.
Set `LD_ACCESS_TOKEN` in your environment to an LD API token with flag read access;
never paste it into commands or chat. No SDK key or interactive login is used.

```sh
flagctl verify <flag-key>                                     # all visible environments, project default
flagctl status <flag-key> --env production                    # one environment
flagctl verify <flag-key> --project developer-tools --env prod
flagctl verify <flag-key> --env production --expect off        # nonzero on mismatch
flagctl verify <flag-key> --env production --json              # structured live configuration
```

The output includes the actual targeting toggle, default/off variation indexes,
percentage fallthrough, rule/target/prerequisite counts, archived status and
browser/mobile SDK availability. Boolean/numeric variation values appear in
text; `--json` also includes string/JSON variation values. Target keys and rule
clause values are omitted from both formats. JSON configuration may still be
sensitive; do not publish it casually.

**ON is not the same as true for everyone.** Rules, prerequisites, individual
targets and percentage rollouts affect what a context receives. `--expect on|off`
requires `--env` and checks only the targeting toggle. This is not SDK evaluation,
a reconciliation/drift comparison, or an audit of future scheduled changes.

The project defaults to `default`; use `--project` for other projects. Environment
names are exact keys, not aliases. Uppercase/underscore legacy flag keys work.
A missing/not-visible flag, permission/auth failure, network error, unexpected
response or expectation mismatch exits nonzero; errors never become an OFF
result. Each invocation makes one bounded HTTPS GET, does not follow redirects,
and sends the token to curl on stdin, not argv or disk. It never creates, toggles,
patches or cancels anything in LD.

### Judging ticket and PR text

`flagctl judge` scores the narrative sections of a ticket body, PR body, or
manifest with an LLM judge (default model `typesafe/jev-router` via OpenRouter),
one call per check, 0-10 each, pass at 7. It needs `OPENROUTER_API_KEY` in the
environment (read from the environment only, passed to `curl` on stdin, never
printed or put in argv).

```sh
flagctl judge --file ticket.md             # or pipe the body on stdin
flagctl judge --pr 123                     # a PR body (via gh)
flagctl judge --flag <flag-key>            # feature.yaml description/rollback/blast radius
flagctl judge --file t.md --only succinct --min-score 7 --json   # CI-friendly
```

Sections come from markdown headings, `**Name:**` lines, or `Name:` lines. The
built-in checks (`checks.json`) are: **Succinct & plain** (every section, 4
sentences max), **Risk of NOT doing** (a "Business Risk" section) and **Monitor
links** (a "Monitoring" section with real `/monitors/<id>` URLs). Objective caps
back up the model: more than 8 sentences caps the score at 4, and no monitor URL
caps monitoring at 3. Pass `--checks my.json` to use your own definitions, and
`--model` or `JEV_MODEL` to change the model. The command exits non-zero when a
check errors or any score is below `--min-score`. Section text is untrusted
input: it is delimited and the judge is told to ignore instructions inside it.

`flagctl lint` catches a mistake the repo validator does not: a `# evidence:` comment
indented inside a `>` or `|` block scalar is parsed as part of the value (for
example leaking into a docs field), not as a comment. `flagctl pr` runs it first
and refuses to continue until the comment is moved above the key.

`flagctl pr` runs the judge on the PR body before it creates a branch or pushes,
and refuses to continue if any check scores below `--min-score` (default 7).
Use `--skip-judge` to bypass it. Dark creates (no production exposure) are
judged only for clarity; rollout PRs get all checks, where the Risk Assessment
section also counts as the "risk of not doing" and "detection" content.
`judge --pr <number-or-URL>` applies the same rule: a PR body with no rollout
schedule is judged for clarity only, and bot-appended summary blocks and table
sections are ignored.

### Rollback

Incident first: turn the production flag OFF in LaunchDarkly per your incident
procedure, then inspect all pending scheduled changes in that production
environment, because a scheduled stage can turn the flag back ON. Coordinate
cancellation of imminent changes, then amend the manifest so the reconciler does
not recreate them, and open a PR (which also needs approval). Verify the pending
changes are gone.

## Commands

```
flagctl new <flag-key> --squad S --owner EMAIL --title T --description D
      [--slug S] [--project P] [--ld-team K] [--client-side] [--mobile-key] [--repo PATH]
flagctl rollout <flag-key> --start RFC3339Z --steps 1,5,25,100   # fills an empty rollout
flagctl edit <flag-key> --start RFC3339Z --steps 1,5,25,100      # replaces existing stages
      [--hours N] [--strategy ld_hash|pos_region_gmv] [--context-kind K] [--repo PATH]
flagctl rollback <flag-key> [--repo PATH]    # clears rollout, prints incident checklist
flagctl pr <flag-key> [--risk-file F] [--base B] [--draft] [--min-score N] [--skip-judge] [--repo PATH]
flagctl lint <flag-key> [--repo PATH]        # `# comment` lines trapped inside >/| block scalars
flagctl validate [--repo PATH]               # runs ./bin/reconciler validate (builds via bolt if missing)
flagctl verify <flag-key> [--project P] [--env E] [--expect on|off] [--json]  # live LD, read-only
flagctl status <flag-key> [same options]     # alias for verify
flagctl judge [--file F | --pr N | --flag KEY | stdin] [--checks F] [--model M] [--only IDS]
      [--min-score N] [--json]
```

`--repo` defaults to `$ENG_GTM_DIR`, then the current directory.

## Test

```sh
cargo test
```
