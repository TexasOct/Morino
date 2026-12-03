#!/usr/bin/env python3
"""Portable stdlib tests; fake process tables and socket paths only."""

import unittest

import daemon_gc


def table(*rows):
    """A fake `ps` reader: (pid, ppid, argv) triples."""
    return lambda: [(pid, ppid, list(argv)) for pid, ppid, argv in rows]


class SocketArgumentTest(unittest.TestCase):
    def test_reads_the_value_after_the_flag(self):
        self.assertEqual(
            daemon_gc.socket_argument(["d", "--listen", "/tmp/x/d.sock"], "--listen"),
            "/tmp/x/d.sock",
        )

    def test_missing_flag_or_value_is_none(self):
        self.assertIsNone(daemon_gc.socket_argument(["d"], "--listen"))
        self.assertIsNone(daemon_gc.socket_argument(["d", "--listen"], "--listen"))


class OrphansTest(unittest.TestCase):
    def orphans(self, rows, sockets=()):
        return daemon_gc.orphans(
            reader=table(*rows),
            exists=lambda path: path in sockets,
        )

    def test_reaps_a_daemon_whose_socket_and_owner_are_gone(self):
        found = self.orphans([(10, 1, ["/w/target/debug/octarium-daemon", "--listen", "/tmp/gone/d.sock"])])
        self.assertEqual(list(found), [10])

    def test_keeps_a_daemon_a_person_is_running(self):
        found = self.orphans(
            [(10, 1, ["/Applications/Octarium.app/Contents/MacOS/octarium-daemon",
                      "--listen", "/Users/x/.octarium/run/daemon.sock"])],
            sockets=["/Users/x/.octarium/run/daemon.sock"],
        )
        self.assertEqual(found, {})

    def test_keeps_a_daemon_a_live_test_owns(self):
        found = self.orphans(
            [
                (5, 1, ["cargo", "nextest", "run"]),
                (10, 5, ["/w/target/debug/octarium-daemon", "--listen", "/tmp/live/d.sock"]),
            ]
        )
        self.assertEqual(found, {})

    def test_ignores_products_without_a_socket_argument(self):
        found = self.orphans([(10, 1, ["/w/target/debug/octarium-daemon"])])
        self.assertEqual(found, {})

    def test_ignores_other_processes(self):
        found = self.orphans([(10, 1, ["/w/target/debug/octarium-client", "--listen", "/tmp/gone/d.sock"])])
        self.assertEqual(found, {})

    def test_reaps_a_daemon_started_by_an_orphaned_supervisor(self):
        found = self.orphans(
            [
                (20, 1, ["/w/target/debug/octarium-supervisor", "--socket", "/tmp/gone/run/daemon.sock"]),
                (21, 20, ["/w/target/debug/octarium-daemon", "--listen", "/tmp/gone/run/daemon.sock"]),
            ]
        )
        self.assertEqual(sorted(found), [20, 21])


if __name__ == "__main__":
    unittest.main()
