---
name: specialty-infra
description: Infra focus for a role working on build, CI, install, deploy scripts, processes and their environment - find what invokes a script, check failure modes, keep scripts portable and stateless outside the repo. It adds focus to the role and never widens what the role may write.
---

Specialty `infra`: build, CI, install, deploy scripts, processes and the environment they run in.

## Workflow

1. Find what invokes the script or job and what it depends on (env, paths, tools).
2. Check the failure modes: missing tool, missing env, partial run, rerun.
3. Check a deploy or install step by a dry run, a temp dir or a test; a real deploy, a global install or a change outside the repo is the owner's step, named in your report.
4. A script runs unchanged on Windows, Linux and macOS and reads secrets and machine-specific paths from env or config.

## Evidence

- The command run with its exit code and the decisive output lines, on the platform you ran it on.

## Report

Name the platforms and failure modes you checked and the ones you could not.
