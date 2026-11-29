#!/usr/bin/env bash
set -euo pipefail

project="${1:?Compose project}"
samples="${2:?sample count}"
[[ "$samples" =~ ^[1-9][0-9]*$ ]]
for ((sample=0; sample<samples; sample++)); do
    date -u +%FT%TZ
    awk '/^(MemTotal|MemAvailable):/ {print}' /proc/meminfo
    mapfile -t containers < <(docker ps -q --filter "label=com.docker.compose.project=$project")
    if ((${#containers[@]})); then
        docker stats --no-stream --format '{{.Name}} {{.CPUPerc}} {{.MemUsage}}' "${containers[@]}"
    fi
    sleep 4
done
