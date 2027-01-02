"""Unit tests for canonical desktop and mobile bundle ID resolution."""

import unittest

import bundle_ids


class BundleIdResolutionTests(unittest.TestCase):
    def test_desktop_precedence(self):
        self.assertEqual(
            bundle_ids.resolve_desktop_bundle_id(env={}),
            bundle_ids.DEFAULT_DESKTOP_BUNDLE_ID,
        )
        self.assertEqual(
            bundle_ids.resolve_desktop_bundle_id(env={"MORINO_BUNDLE_ID": "  com.example.gen  "}),
            "com.example.gen",
        )
        self.assertEqual(
            bundle_ids.resolve_desktop_bundle_id(
                env={
                    "MORINO_BUNDLE_ID": "com.example.gen",
                    "MORINO_DESKTOP_BUNDLE_ID": " com.example.desk ",
                }
            ),
            "com.example.desk",
        )
        self.assertEqual(
            bundle_ids.resolve_desktop_bundle_id(
                override=" com.example.cli ",
                env={
                    "MORINO_BUNDLE_ID": "com.example.gen",
                    "MORINO_DESKTOP_BUNDLE_ID": "com.example.desk",
                },
            ),
            "com.example.cli",
        )

    def test_mobile_precedence_for_ios_and_android(self):
        for platform in ("ios", "android"):
            with self.subTest(platform=platform):
                self.assertEqual(
                    bundle_ids.resolve_mobile_bundle_id(platform, env={}),
                    bundle_ids.DEFAULT_MOBILE_BUNDLE_ID,
                )
                self.assertEqual(
                    bundle_ids.resolve_mobile_bundle_id(
                        platform, env={"MORINO_BUNDLE_ID": "com.example.gen"}
                    ),
                    "com.example.gen",
                )
                self.assertEqual(
                    bundle_ids.resolve_mobile_bundle_id(
                        platform,
                        env={
                            "MORINO_BUNDLE_ID": "com.example.gen",
                            "MORINO_MOBILE_BUNDLE_ID": "com.example.mob",
                        },
                    ),
                    "com.example.mob",
                )

        self.assertEqual(
            bundle_ids.resolve_mobile_bundle_id(
                "ios",
                env={
                    "MORINO_BUNDLE_ID": "com.example.gen",
                    "MORINO_MOBILE_BUNDLE_ID": "com.example.mob",
                    "MORINO_IOS_BUNDLE_ID": " com.example.ios ",
                    "MORINO_ANDROID_BUNDLE_ID": "com.example.and",
                },
            ),
            "com.example.ios",
        )
        self.assertEqual(
            bundle_ids.resolve_mobile_bundle_id(
                "android",
                env={
                    "MORINO_BUNDLE_ID": "com.example.gen",
                    "MORINO_MOBILE_BUNDLE_ID": "com.example.mob",
                    "MORINO_IOS_BUNDLE_ID": "com.example.ios",
                    "MORINO_ANDROID_BUNDLE_ID": " com.example.and ",
                },
            ),
            "com.example.and",
        )
        self.assertEqual(
            bundle_ids.resolve_mobile_bundle_id(
                "ios",
                override="com.example.override",
                env={"MORINO_IOS_BUNDLE_ID": "com.example.ios"},
            ),
            "com.example.override",
        )
        self.assertEqual(
            bundle_ids.resolve_mobile_bundle_id(
                "ios",
                override="   ",
                env={"MORINO_IOS_BUNDLE_ID": "", "MORINO_MOBILE_BUNDLE_ID": "com.example.mob"},
            ),
            "com.example.mob",
        )


if __name__ == "__main__":
    unittest.main()
