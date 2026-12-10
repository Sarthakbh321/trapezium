<!-- Title: Conventional Commit, e.g. `feat(core): add network allowlist`. It becomes the squash-merge commit. -->

## What & why

<!-- What changed and why. Link issues: Closes #123 -->

## How to verify

<!-- Steps or commands a reviewer can run. -->

## Checklist

- [ ] `pnpm check` and `pnpm check:rust` pass
- [ ] Tests added or updated (deterministic: no network, no real clock, fixed seeds)
- [ ] Security-critical paths: adversarial test added for any new op or config option
- [ ] Dev docs updated (`apps/docs-dev`), or not needed
- [ ] User docs updated (`apps/docs`), or not user-visible
