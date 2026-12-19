"""source.py의 테스트. 실행: python3 tests/test_source.py"""
import os
import re
import subprocess
import sys
import tempfile
import time
import types
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "workflow"))
import source  # noqa: E402

PROJECT = types.SimpleNamespace(
    editable=re.compile(r"^(apps|modules)/[^/]+/src/main/(java/.+\.java|resources/(?!db/|application)[^.].*)$"),
    addable=re.compile(r"^(apps|modules)/[^/]+/src/test/java/.+\.java$"),
    gradle_project=lambda path: ":" + str(path).split("/")[1])


def tree(root, files):
    for name, text in files.items():
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
    return root


BASE = {
    "build.gradle": "a", "modules/pricing/build.gradle": "a", "deploy/package.sh": "a", "CLAUDE.md": "a",
    "modules/pricing/src/main/java/p/Rule.java": "a", "modules/pricing/src/test/java/p/RuleTest.java": "a",
    "modules/pricing/src/main/resources/db/migration/pricing/V1__a.sql": "a",
    "apps/shop-web/src/main/resources/application.yml": "a", "modules/search/src/main/resources/search/i.json": "a",
}


class ForbiddenChangesTest(unittest.TestCase):

    def changed(self, files, delete=()):
        root = Path(tempfile.mkdtemp(prefix="verify-test-"))
        base, changed = tree(root / "base", BASE), tree(root / "source", {**BASE, **files})
        for name in delete:
            (changed / name).unlink()
        return source.forbidden_changes(PROJECT, base, changed)

    def test_main_code_and_new_tests_are_allowed(self):
        self.assertEqual(self.changed({
            "modules/pricing/src/main/java/p/Rule.java": "b", "modules/pricing/src/main/java/p/New.java": "b",
            "modules/pricing/src/test/java/p/NewTest.java": "b", "modules/search/src/main/resources/search/i.json": "b",
            "modules/pricing/build/classes/x.class": "b", ".gradle/x": "b"}), [])

    def test_existing_tests_build_files_and_settings_are_refused(self):
        for name in ("modules/pricing/src/test/java/p/RuleTest.java", "build.gradle", "modules/pricing/build.gradle",
                     "deploy/package.sh", "CLAUDE.md", "apps/shop-web/src/main/resources/application.yml",
                     "modules/pricing/src/main/resources/db/migration/pricing/V1__a.sql"):
            self.assertEqual(self.changed({name: "b"}), [name])

    def test_new_files_outside_the_allowed_places_are_refused(self):
        for name in ("modules/pricing/src/main/resources/db/migration/pricing/V2__b.sql", "gradle/init.gradle",
                     "modules/pricing/src/test/resources/junit-platform.properties", ".github/workflows/x.yml",
                     "modules/new/build.gradle", "apps/shop-web/src/main/resources/application-x.yml"):
            self.assertEqual(self.changed({name: "b"}), [name])

    def test_deleted_test_is_refused(self):
        name = "modules/pricing/src/test/java/p/RuleTest.java"
        self.assertEqual(self.changed({}, delete=[name]), [name])

    def test_symbolic_link_is_refused(self):
        root = Path(tempfile.mkdtemp(prefix="verify-test-"))
        base, changed = tree(root / "base", BASE), tree(root / "source", BASE)
        (changed / "modules/pricing/src/main/java/p/Link.java").symlink_to("/etc/hosts")
        self.assertEqual(source.forbidden_changes(PROJECT, base, changed), ["modules/pricing/src/main/java/p/Link.java"])


class SourceCopyTest(unittest.TestCase):

    def setUp(self):
        self.root = Path(tempfile.mkdtemp(prefix="source-test-"))
        self.repo = self.root / "repo"
        self.repo.mkdir()
        self.git("init", "-q")
        (self.repo / "a.txt").write_text("old")
        self.commit("first")
        (self.repo / "a.txt").write_text("new")
        (self.repo / "tools").mkdir()
        (self.repo / "tools/answer.py").write_text("answer")
        self.commit("second")

    def git(self, *args):
        return subprocess.run(["git", "-C", str(self.repo), "-c", "user.name=t", "-c", "user.email=t@t", *args],
                              check=True, capture_output=True, text=True).stdout.strip()

    def commit(self, message):
        self.git("add", ".")
        self.git("commit", "-qm", message)

    def test_copy_has_the_commit_without_git(self):
        target = self.root / "copy"
        source.copy_source(self.repo, "HEAD^", target)
        self.assertEqual((target / "a.txt").read_text(), "old")
        self.assertFalse((target / ".git").exists())

    def test_copy_leaves_out_the_tools(self):
        source.copy_source(self.repo, "HEAD", self.root / "copy", hidden=["tools"])
        self.assertEqual(sorted(path.name for path in (self.root / "copy").iterdir()), ["a.txt"])

    def test_hidden_names_folders_files_and_paths_below(self):
        tree(self.repo, {"key.pem": "k", "app/config/dev.properties": "p", "app/config/prod.properties": "p",
                         "app/key.pem": "k", "app/config-notes.txt": "n"})
        subprocess.run(["git", "-C", self.repo, "add", "."], check=True)
        subprocess.run(["git", "-C", self.repo, "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "more"], check=True)
        source.copy_source(self.repo, "HEAD", self.root / "copy2", ("key.pem", "app/config/dev.properties", "app/conf"))
        names = set(source.files(self.root / "copy2"))
        self.assertTrue({"app/config/prod.properties", "app/key.pem", "app/config-notes.txt"} <= names)
        self.assertFalse({"key.pem", "app/config/dev.properties"} & names)

    def test_copy_inside_the_repository_is_refused(self):
        with self.assertRaises(source.SourceError):
            source.copy_source(self.repo, "HEAD", self.repo / "inside")


class NewTestFilesTest(unittest.TestCase):

    def test_finds_added_test_classes_by_module(self):
        root = Path(tempfile.mkdtemp(prefix="fix-test-"))
        for side in ("base", "source"):
            (root / side / "modules/pricing/src/test/java/p").mkdir(parents=True)
            (root / side / "modules/pricing/src/test/java/p/OldTest.java").write_text("a")
        (root / "source/modules/pricing/src/test/java/p/NewTest.java").write_text("a")
        self.assertEqual(source.added_tests(PROJECT, root / "base", root / "source"),
                         {"modules/pricing/src/test/java/p/NewTest.java": (":pricing", "p.NewTest")})


class RunFolderTest(unittest.TestCase):

    def setUp(self):
        self.root = Path(tempfile.mkdtemp(prefix="run-test-"))

    def run_folder(self, name, days_ago=0.0, marked=True):
        run = self.root / name
        (run / "source/build").mkdir(parents=True)
        (run / "source/A.java").write_text("a")
        (run / "app-after.json").write_text("{}")
        if marked:
            source.mark_run(run)
            at = time.time() - days_ago * 86400
            os.utime(run / source.RUN_MARK, (at, at))
        return run

    def test_copies_are_dropped_and_logs_stay(self):
        run = self.run_folder("F-01")
        source.drop_copies(run)
        self.assertFalse((run / "source").exists())
        self.assertTrue((run / "app-after.json").exists())

    def test_screens_stay_when_copies_are_dropped(self):
        run = self.run_folder("F-01")
        (run / "screens").mkdir()
        (run / "screens/01-after.png").write_text("p")
        source.drop_copies(run)
        self.assertFalse((run / "source").exists())
        self.assertTrue((run / "screens/01-after.png").exists())

    def test_folder_this_tool_did_not_make_is_refused(self):
        run = self.run_folder("mine", marked=False)
        with self.assertRaises(source.SourceError):
            source.drop_copies(run)
        self.assertTrue((run / "source/A.java").exists())

    def test_linked_folder_is_not_followed(self):
        run, outside = self.run_folder("F-01"), self.root / "outside"
        outside.mkdir()
        (outside / "keep").write_text("k")
        (run / "link").symlink_to(outside)
        (run / "source/link").symlink_to(outside)
        source.drop_copies(run)
        self.assertTrue((outside / "keep").exists())

    def test_only_old_runs_expire(self):
        old, recent = self.run_folder("old", source.KEEP_DAYS + 0.1), self.run_folder("recent", source.KEEP_DAYS - 0.1)
        other = self.run_folder("other", marked=False)
        source.drop_expired(self.root)
        self.assertEqual([(run / "source").exists() for run in (old, recent, other)], [False, True, True])

    def test_missing_work_folder_is_fine(self):
        source.drop_expired(self.root / "none")


if __name__ == "__main__":
    unittest.main()
