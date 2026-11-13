#!/usr/bin/env bash
root="$(cd "$(dirname "$0")/../.." && pwd)"; id="$1"; t=0; lim=${CI_TIMEOUT:-170}
while [ ! -f "$root/out/ci/res/$id.done" ]; do sleep 2; t=$((t+2)); if [ $t -ge $lim ]; then echo "PENDING id=$id"; exit 124; fi; done
cat "$root/out/ci/res/$id.log"; code=$(tr -d '\r\n ' < "$root/out/ci/res/$id.done"); echo "EXIT=$code"; [ "$code" = "0" ]
