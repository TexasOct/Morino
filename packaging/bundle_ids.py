#!/usr/bin/env python3
"""Single source of truth for desktop and mobile bundle IDs and env-var resolution."""

from __future__ import annotations

from collections.abc import Mapping
import os

DEFAULT_DESKTOP_BUNDLE_ID = "app.morino.desktop"
DEFAULT_MOBILE_BUNDLE_ID = "app.morino.mobile"

BUNDLE_ID_ENV_VARS = (
    "MORINO_BUNDLE_ID",
    "MORINO_DESKTOP_BUNDLE_ID",
    "MORINO_MOBILE_BUNDLE_ID",
    "MORINO_IOS_BUNDLE_ID",
    "MORINO_ANDROID_BUNDLE_ID",
)


def _first_nonempty(*values: str | None) -> str | None:
    for value in values:
        if value is None:
            continue
        cleaned = value.strip()
        if cleaned:
            return cleaned
    return None


def resolve_desktop_bundle_id(
    override: str | None = None,
    env: Mapping[str, str] | None = None,
) -> str:
    """Resolve macOS/Linux bundle ID: override -> MORINO_DESKTOP_BUNDLE_ID -> MORINO_BUNDLE_ID -> default."""
    source = os.environ if env is None else env
    return (
        _first_nonempty(
            override,
            source.get("MORINO_DESKTOP_BUNDLE_ID"),
            source.get("MORINO_BUNDLE_ID"),
        )
        or DEFAULT_DESKTOP_BUNDLE_ID
    )


def resolve_mobile_bundle_id(
    platform: str | None = None,
    override: str | None = None,
    env: Mapping[str, str] | None = None,
) -> str:
    """Resolve iOS/Android bundle ID with platform-specific, mobile, generic, then default precedence."""
    source = os.environ if env is None else env
    platform_var = {
        "ios": "MORINO_IOS_BUNDLE_ID",
        "android": "MORINO_ANDROID_BUNDLE_ID",
    }.get((platform or "").strip().lower())
    return (
        _first_nonempty(
            override,
            source.get(platform_var) if platform_var else None,
            source.get("MORINO_MOBILE_BUNDLE_ID"),
            source.get("MORINO_BUNDLE_ID"),
        )
        or DEFAULT_MOBILE_BUNDLE_ID
    )
