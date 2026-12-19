"""containers.py의 테스트. Docker를 부르지 않는다. 실행: python3 tests/test_containers.py"""
import fcntl
import os
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "workflow"))
import containers  # noqa: E402


class LeftoverTest(unittest.TestCase):

    def test_only_containers_of_dead_runs_are_leftovers(self):
        ended = subprocess.Popen(["true"])
        ended.wait()
        listing = f"aaa {ended.pid}\nbbb {os.getpid()}\nccc \nddd x\n"
        self.assertEqual(containers.leftovers(listing), ["aaa"])

    def test_nothing_running(self):
        self.assertEqual(containers.leftovers(""), [])


class NamedTest(unittest.TestCase):

    def test_only_the_given_names_are_removed(self):
        self.assertEqual(containers.named("aaa shop-db\nbbb shop-db-2\nccc other\n", ["shop-db", "shop-search"]), ["aaa"])


class IdleTest(unittest.TestCase):

    def setUp(self):
        self.work = Path(tempfile.mkdtemp(prefix="idle-test-"))
        self.removed = []

    def watch(self, seconds=0.3):
        containers.watch(self.work, seconds, lambda: self.removed.append(time.time()), poll=0.05)

    def test_removes_after_the_idle_time(self):
        containers.touch(self.work)
        started = time.time()
        self.watch()
        self.assertEqual(len(self.removed), 1)
        self.assertGreaterEqual(self.removed[0] - started, 0.25)

    def test_use_in_between_postpones(self):
        containers.touch(self.work)
        started = time.time()
        threading.Timer(0.2, containers.touch, [self.work]).start()
        self.watch()
        self.assertGreaterEqual(self.removed[0] - started, 0.45)

    def test_running_check_is_not_interrupted(self):
        containers.touch(self.work)
        started = time.time()
        with (self.work / "lock").open("w") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            threading.Timer(0.8, fcntl.flock, [lock, fcntl.LOCK_UN]).start()
            self.watch()
        self.assertGreaterEqual(self.removed[0] - started, 0.75)

    def test_second_watcher_leaves_it_to_the_first(self):
        containers.touch(self.work)
        with (self.work / "idle.lock").open("w") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            self.watch()
        self.assertEqual(self.removed, [])

    def test_watcher_ends_when_the_work_folder_is_gone(self):
        self.watch()
        self.assertEqual(self.removed, [])


if __name__ == "__main__":
    unittest.main()
