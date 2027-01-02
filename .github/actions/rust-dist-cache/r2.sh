#!/usr/bin/env bash
# One atomic snapshot per compatible toolchain. A changed dependency hash
# restores the previous snapshot but still runs the warmup.
set -euo pipefail
export AWS_DEFAULT_REGION=auto AWS_PAGER="" AWS_REQUEST_CHECKSUM_CALCULATION=when_required
# Bash 3.2 does not reliably apply errexit to failed [[ ... ]] commands.
reject() {
  echo "R2 cache: $1" >&2
  exit 1
}
[[ "$CACHE_KEY" =~ ^[a-zA-Z0-9_-]+-[0-9a-f]{8}$ ]] || reject "invalid cache key"
prefix=${CACHE_KEY%-*}-
object="nsh/v1/${prefix}latest.tar.zst"
archive=$(mktemp "$RUNNER_TEMP/morino-cache.XXXXXXXX")
trap 'rm -f "$archive" "$archive.err"' EXIT
s3=(aws --endpoint-url "$R2_ENDPOINT")

case "$1" in
  restore)
    started=$SECONDS
    if ! matched=$("${s3[@]}" s3api get-object --bucket "$R2_BUCKET" --key "$object" \
      --query Metadata.cachekey --output text "$archive" 2>"$archive.err"); then
      if grep -q '(NoSuchKey)' "$archive.err"; then
        echo "No R2 snapshot for $object yet"
        exit 0
      fi
      cat "$archive.err" >&2
      exit 1
    fi
    [[ "$matched" == "$prefix"* && "${matched#"$prefix"}" =~ ^[0-9a-f]{8}$ ]] || reject "incompatible snapshot"
    echo "R2 download $((SECONDS-started))s ($(wc -c < "$archive") bytes)"
    started=$SECONDS
    zstd -dc "$archive" | tar -xf - -C "$HOME"
    echo "R2 extraction $((SECONDS-started))s"
    echo "Restored R2 snapshot $matched"
    echo "matched=$matched" >> "$GITHUB_OUTPUT"
    if [[ "$matched" == "$CACHE_KEY" ]]; then echo "hit=true" >> "$GITHUB_OUTPUT"; fi
    ;;
  save)
    [[ "${GITHUB_REF:-}" == refs/heads/main ]] || reject "only main may save snapshots"
    paths=()
    saved_app=""
    while IFS= read -r path; do
      [[ -e "$path" ]] || continue
      [[ "$path" == "$HOME/"* && "$path" != */../* && "$path" != */.. ]] || reject "invalid cache path"
      paths+=("${path#"$HOME/"}")
      # NSH creates the wrapper sources after cache resolution. Keep their
      # mtimes alongside the binary fingerprints, but exclude session locks.
      case "$path" in
        */.nsh/rust/Cargo.lock|*/.nsh/rust-describe/Cargo.lock)
          ws=${path%/*}
          app=${ws%/*}
          if [[ "$app" != "$saved_app" ]]; then
            for item in "$app"/{cargo-nshm-cache,describe-cache,describe-stat-cache}.json; do
              [[ -f "$item" && ! -L "$item" ]] || continue
              paths+=("${item#"$HOME/"}")
            done
            saved_app=$app
          fi
          for item in "$ws"/{target,.built,Cargo.toml,description.json} "$ws"/*/{Cargo.toml,*.rs}; do
            [[ -e "$item" && ! -L "$item" ]] || continue
            paths+=("${item#"$HOME/"}")
          done
          ;;
      esac
    done <<< "$CACHE_PATHS"
    [[ ${#paths[@]} -gt 0 ]] || reject "no cache paths"
    # NSH description stamps include the binary mtime in nanoseconds.
    # GNU tar's default format rounds it down to whole seconds.
    COPYFILE_DISABLE=1 tar --format=pax -cf - -C "$HOME" -- "${paths[@]}" | zstd -T2 -3 -o "$archive" -f
    "${s3[@]}" s3 cp "$archive" "s3://$R2_BUCKET/$object" --metadata "cachekey=$CACHE_KEY" --only-show-errors
    ;;
  *) exit 2 ;;
esac
