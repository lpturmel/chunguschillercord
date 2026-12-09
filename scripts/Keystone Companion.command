#!/bin/zsh
set -eu
TASK_REPO_DIR="${0:A:h:h}"
cd "$TASK_REPO_DIR"
cargo build --locked
exec ./target/debug/chunguschillercord --keystones watch
