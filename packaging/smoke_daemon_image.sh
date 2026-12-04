#!/usr/bin/env bash
# Package and test one native architecture. The image never rebuilds Rust.
set -euo pipefail
out=$1
arch=$2
tag=$(<"$out/image-tag")
artifact="$out/container"
mkdir "$artifact"
cp packaging/daemon/{compose.yaml,container.env.example,README.md} "$artifact/"
{
    printf 'OCTARIUM_IMAGE=%s\n' "$tag"
    grep -v '^OCTARIUM_IMAGE=' packaging/daemon/compose.env.example
} > "$artifact/compose.env.example"

docker build --platform "linux/$arch" --tag "$tag" "$out/image"
[[ $(docker image inspect --format '{{.Os}}/{{.Architecture}}' "$tag") == "linux/$arch" ]]
docker save "$tag" | gzip -n > "$artifact/octarium-daemon-${tag#*:}.image.tar.gz"
docker image rm "$tag"
docker load --input "$artifact/octarium-daemon-${tag#*:}.image.tar.gz"
actual=$(docker run --rm --entrypoint sha256sum "$tag" /usr/local/bin/octarium-daemon)
[[ ${actual%% *} == "$(<"$out/binary-sha256")" ]]

smoke=$(mktemp -d)
cleanup() {
    docker compose --env-file "$smoke/.env" -f "$smoke/compose.yaml" down --timeout 30 || true
    rm -rf -- "$smoke"
}
trap cleanup EXIT
cp "$artifact/compose.yaml" "$smoke/"
mkdir -m 700 "$smoke"/{state,run,workspaces}
cat > "$smoke/.env" <<EOF
OCTARIUM_IMAGE=$tag
OCTARIUM_UID=$(id -u)
OCTARIUM_GID=$(id -g)
OCTARIUM_STATE_DIR=./state
OCTARIUM_RUNTIME_DIR=./run
OCTARIUM_WORKSPACES_DIR=./workspaces
EOF
printf 'OCTARIUM_SESSION_DIR=/var/lib/octarium/history\nOCTARIUM_LISTEN_REMOTE=invalid-if-read\n' > "$smoke/container.env"
compose=(docker compose --env-file "$smoke/.env" -f "$smoke/compose.yaml")
"${compose[@]}" up --wait --wait-timeout 75 || { "${compose[@]}" logs; exit 1; }
"$out"/octarium-daemon-*/bin/octarium-daemon health --socket "$smoke/run/daemon.sock"
container=$("${compose[@]}" ps -q daemon)
"${compose[@]}" stop --timeout 30
[[ $(docker inspect --format '{{.State.ExitCode}}' "$container") == 0 ]]
[[ ! -e "$smoke/run/daemon.sock" ]]
cp "$smoke/state/data/activation-v1.json" "$smoke/activation-before.json"
"${compose[@]}" rm --force daemon
"${compose[@]}" up --wait --wait-timeout 75 || { "${compose[@]}" logs; exit 1; }
"$out"/octarium-daemon-*/bin/octarium-daemon health --socket "$smoke/run/daemon.sock"
cmp "$smoke/activation-before.json" "$smoke/state/data/activation-v1.json"
"${compose[@]}" stop --timeout 30
(
    cd "$artifact"
    shasum -a 256 -- ./*.tar.gz ./compose.yaml ./*.example ./README.md > SHA256SUMS
)
