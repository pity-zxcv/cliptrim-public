#!/usr/bin/env bash
# Linux 側から Windows の ci-watch.ps1 へ要求を出し、完了まで待って結果を表示する。
# 使い方: tools/dev/ci.sh build | test-core [Filter] | harness | all ...   （最大待ち: CI_TIMEOUT 秒、既定 170）
root="$(cd "$(dirname "$0")/../.." && pwd)"
id="r$(date +%s%N)"
pre=""; [ -n "$CI_WT" ] && pre="wt=$CI_WT "; echo "$pre$*" > "$root/out/ci/req/$id.txt.tmp" && mv "$root/out/ci/req/$id.txt.tmp" "$root/out/ci/req/$id.txt"
t=0; lim=${CI_TIMEOUT:-170}
while [ ! -f "$root/out/ci/res/$id.done" ]; do sleep 2; t=$((t+2)); if [ $t -ge $lim ]; then echo "PENDING id=$id (still running; poll: tools/dev/ci-wait.sh $id)"; exit 124; fi; done
cat "$root/out/ci/res/$id.log"; code=$(tr -d '\r\n ' < "$root/out/ci/res/$id.done"); echo "EXIT=$code"; [ "$code" = "0" ]
