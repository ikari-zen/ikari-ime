#!/bin/bash
# scripts/ane-timeouts.sh の数え方を、固定のログ（scripts/testdata/ane-timeouts/）で確かめる。log コマンドは呼ばない。
set -euo pipefail
exec "$(dirname "${BASH_SOURCE[0]}")/ane-timeouts.sh" --self-test
