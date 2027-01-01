"""Remove older dependency snapshots after successful main warmups."""

import json
import os
import re
import subprocess
from datetime import datetime

PREFIXES = {
    "macos-arm64": "morino-v1-nsh2-dist-macos-arm64-nsh-Darwin-arm64",
    "ios-arm64": "morino-v1-nsh2-dist-ios-arm64-nsh-Darwin-arm64",
    "android-arm64": "morino-v1-nsh2-dist-android-arm64-nsh-Linux-x86_64",
    "linux-x64": "morino-v1-dist-linux-x64-Linux-x64",
    "linux-arm64-daemon": "morino-v1-dist-linux-arm64-daemon-Linux-arm64",
}


def superseded(caches, results):
    groups = {}
    for cache in caches:
        if cache["ref"] != "refs/heads/main" or cache["size_in_bytes"] <= 0:
            continue
        # The final hash identifies dependencies. Keep toolchains and archive
        # versions separate, just as the restore action does.
        for job, prefix in PREFIXES.items():
            if results.get(job, {}).get("result") != "success":
                continue
            if re.fullmatch(rf"{prefix}-[0-9a-f]{{8}}-[0-9a-f]{{8}}", cache["key"]):
                group = (cache["key"].rsplit("-", 1)[0], cache["version"])
                groups.setdefault(group, []).append(cache)
                break
    for snapshots in groups.values():
        timestamps = [datetime.fromisoformat(item["created_at"].replace("Z", "+00:00"))
                      for item in snapshots]
        newest = max(timestamps)
        for item, created in zip(snapshots, timestamps):
            if created < newest:
                yield item


def main():
    results = json.loads(os.environ["WARMUP_RESULTS"])
    endpoint = "repos/{owner}/{repo}/actions/caches"
    pages = json.loads(subprocess.check_output([
        "gh", "api", "--paginate", "--slurp", f"{endpoint}?ref=refs/heads/main&per_page=100"
    ]))
    caches = (item for page in pages for item in page["actions_caches"])
    for item in superseded(caches, results):
        print(f"Deleting {item['key']} ({item['size_in_bytes']} bytes)", flush=True)
        subprocess.run(["gh", "api", "--method", "DELETE", f"{endpoint}/{item['id']}"], check=True)


if __name__ == "__main__":
    main()
