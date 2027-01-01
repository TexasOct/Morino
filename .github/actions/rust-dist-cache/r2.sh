#!/usr/bin/env bash
# One atomic snapshot per compatible toolchain. A changed dependency hash
# restores the previous snapshot but still runs the warmup.
set -euo pipefail
export AWS_DEFAULT_REGION=auto AWS_PAGER="" AWS_REQUEST_CHECKSUM_CALCULATION=when_required
[[ "$CACHE_KEY" =~ ^[a-zA-Z0-9_-]+-[0-9a-f]{8}$ ]]
prefix=${CACHE_KEY%-*}-
object="nsh/v1/${prefix}latest.tar.zst"
archive=$(mktemp "$RUNNER_TEMP/morino-cache.XXXXXXXX")
trap 'rm -f "$archive"' EXIT
s3=(aws --endpoint-url "$R2_ENDPOINT")

case "$1" in
  restore)
    matched=$("${s3[@]}" s3api get-object --bucket "$R2_BUCKET" --key "$object" \
      --query Metadata.cachekey --output text "$archive") || exit 1
    [[ "$matched" == "$prefix"* && "${matched#"$prefix"}" =~ ^[0-9a-f]{8}$ ]]
    zstd -dc "$archive" | tar -xf - -C "$HOME"
    echo "matched=$matched" >> "$GITHUB_OUTPUT"
    if [[ "$matched" == "$CACHE_KEY" ]]; then echo "hit=true" >> "$GITHUB_OUTPUT"; fi
    ;;
  save)
    [[ "$GITHUB_REF" == refs/heads/main ]]
    paths=()
    while IFS= read -r path; do
      [[ -e "$path" ]] || continue
      [[ "$path" == "$HOME/"* && "$path" != */../* ]]
      paths+=("${path#"$HOME/"}")
    done <<< "$CACHE_PATHS"
    [[ ${#paths[@]} -gt 0 ]]
    COPYFILE_DISABLE=1 tar -cf - -C "$HOME" -- "${paths[@]}" | zstd -T2 -3 -o "$archive" -f
    "${s3[@]}" s3 cp "$archive" "s3://$R2_BUCKET/$object" --metadata "cachekey=$CACHE_KEY" --only-show-errors
    ;;
  *) exit 2 ;;
esac
