# flagctl

A small, dependency-free Rust CLI that scaffolds and manages feature-flag
manifests in an `eng-gtm` checkout. It only edits local files. It never talks to
LaunchDarkly or GitHub, and embeds no organization data, credentials, or tokens:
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

## Build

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
5. **Wait for the gate and human approval.** Do not merge around the governance
   gate or request bypasses. After merge, the reconciler applies the change to
   LD; check the CI run rather than LD to confirm.
6. **Application code** stays in its own repo and reads the flag by key. Land it
   behind the flag after PR 1 merges.

`rollout` only fills an empty `production_rollout: []`. To change existing
stages, edit `flag.yaml` by hand and treat it as a production change (it needs
approval and a Risk Assessment).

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
flagctl rollout <flag-key> --start RFC3339Z --steps 1,5,25,100
      [--hours N] [--strategy ld_hash|pos_region_gmv] [--context-kind K] [--repo PATH]
flagctl validate [--repo PATH]    # runs ./bin/reconciler validate (builds via bolt if missing)
```

`--repo` defaults to `$ENG_GTM_DIR`, then the current directory.

## Test

```sh
cargo test
```
