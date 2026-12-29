#!/bin/sh
# Build three local commits. No Python code runs on the host.
set -eu
[ "$#" -eq 1 ] || { echo "Usage: sh create.sh NEW_DIRECTORY" >&2; exit 2; }
src=$(cd "$(dirname "$0")" && pwd -P)
mkdir -m 700 -- "$1"
cd -- "$1"
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_COMMON_DIR GIT_OBJECT_DIRECTORY
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
export GIT_AUTHOR_NAME="Hypertrial Example" GIT_AUTHOR_EMAIL="example@example.invalid"
export GIT_COMMITTER_NAME="$GIT_AUTHOR_NAME" GIT_COMMITTER_EMAIL="$GIT_AUTHOR_EMAIL"
export GIT_AUTHOR_DATE="2026-01-01T00:00:00Z" GIT_COMMITTER_DATE="2026-01-01T00:00:00Z"
git init -q --template= -b example
mkdir waiting_queue
cp "$src/queue_source.py" waiting_queue/__init__.py
cp "$src/behavior.json" "$src/test_queue.py" .
git add waiting_queue/__init__.py behavior.json test_queue.py
git commit -qm "A. Reject without changing size"
sed '/raise QueueFull/i\
            self._items.append(item)
' "$src/queue_source.py" > waiting_queue/__init__.py
git commit -qam "B. Append before raising"
cp "$src/queue_source.py" waiting_queue/__init__.py
git commit -qam "C. Restore rejection without mutation"
git switch -q --detach example~2
