# flagctl

A small, dependency-free Rust CLI that scaffolds and manages feature-flag
manifests in an `eng-gtm` checkout (one `features/<squad>/<slug>/` directory per
flag, with `feature.yaml` and `flag.yaml`).

It reads templates and the squad list from your checkout at runtime and embeds
no organization-specific data, credentials, or tokens. It never talks to
LaunchDarkly or GitHub.

## Build

```sh
cargo build --release   # binary: target/release/flagctl
```

## Usage

Run inside the checkout, or pass `--repo <path>` (or set `ENG_GTM_DIR`).

```sh
# 1. Day-0 dark create: flag OFF in production, ON in lower environments
flagctl new pos.inventory.rapid-item-scan \
  --squad pos-inventory --owner you@example.com \
  --title "Rapid Item Scan" --description "What and why" \
  --client-side

# Non-default LaunchDarkly project
flagctl new dev.flux.my-flag --squad flux --owner you@example.com \
  --title "My flag" --description "..." --project vape --ld-team <team-key>

# 2. Production rollout: fills production_rollout and prints a PR body skeleton
flagctl rollout pos.inventory.rapid-item-scan \
  --start 2027-01-20T16:00:00Z --steps 1,5,25,50,100 --hours 2 \
  --strategy pos_region_gmv

# 3. Run the repo's own validator (builds ./bin/reconciler via bolt if missing)
flagctl validate
```

`rollout` only fills an empty `production_rollout: []`; edit existing stages by
hand. `--start` must be a future RFC3339 UTC time. Production-changing PRs
still need a `## Risk Assessment` and the approvals your governance requires.

## Test

```sh
cargo test
```
