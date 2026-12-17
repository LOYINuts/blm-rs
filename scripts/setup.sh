#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
git config core.hooksPath .githooks
git config commit.template .gitmessage
chmod +x .githooks/pre-commit .githooks/commit-msg scripts/*.sh 2>/dev/null || true
printf '%s\n' "Configured Git hooks (.githooks) and commit template (.gitmessage)."
