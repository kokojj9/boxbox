"""project.py의 테스트. 실행: python3 tests/test_project.py"""
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "workflow"))
import project  # noqa: E402

VALUES = {"name": "shop", "editable": "^src/main/", "addable": "^src/test/", "module": "^(?P<module>[^/]+)/", "hidden": ["tools"],
          "dependencies": ["testClasses"], "docker_images": [], "test_runner": "run/limit.sh", "app_check": "check.py",
          "guide": "guide.md", "target_branch": "develop", "required_checks": ["build"]}


class ProjectTest(unittest.TestCase):

    def setUp(self):
        self.root = Path(tempfile.mkdtemp(prefix="project-test-")).resolve()
        subprocess.run(["git", "-C", str(self.root), "init", "-q"], check=True)
        (self.root / "tools").mkdir()
        (self.root / "tools/guide.md").write_text("프레임워크: Spring")
        (self.root / "tools/project.json").write_text(json.dumps(VALUES))

    def load(self):
        return project.load(self.root / "tools/project.json")

    def test_paths_come_from_the_repository_not_from_this_folder(self):
        loaded = self.load()
        self.assertEqual((loaded.root, loaded.app_check), (self.root, self.root / "tools/check.py"))
        self.assertEqual(loaded.gradle_project("web/build/x.xml"), ":web")

    def test_missing_test_runner_falls_back_to_gradlew(self):
        self.assertIsNone(self.load().test_runner)
        (self.root / "run").mkdir()
        (self.root / "run/limit.sh").touch()
        self.assertEqual(self.load().test_runner, self.root / "run/limit.sh")

    def test_prompt_ends_with_the_project_guide(self):
        for name in ("diagnose", "fix", "review", "confirm"):
            self.assertTrue(self.load().prompt(name).endswith("프레임워크: Spring"), name)

    def test_common_folder_has_no_personal_path(self):
        for path in (Path(project.__file__).parent).rglob("*"):
            if path.suffix in (".py", ".md"):
                self.assertNotIn("/Users/", path.read_text(), path.name)


if __name__ == "__main__":
    unittest.main()
