"""isolation.py의 테스트. 실행: python3 tests/test_isolation.py"""
import http.server
import subprocess
import sys
import tempfile
import threading
import types
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "workflow"))
import isolation  # noqa: E402


class SandboxTest(unittest.TestCase):

    def setUp(self):
        root = Path(tempfile.mkdtemp(prefix="isolation-test-")).resolve()
        self.box = isolation.Isolation(types.SimpleNamespace(work=root / "work", gradle_home=root / "gradle", dependencies=()))
        self.source = Path(tempfile.mkdtemp(prefix="isolation-test-")).resolve()

    def run_inside(self, *args):
        return subprocess.run([*self.box.command(self.source), *args], capture_output=True, text=True)

    def test_source_is_writable_and_home_is_not_readable(self):
        self.assertEqual(self.run_inside("touch", str(self.source / "a")).returncode, 0)
        self.assertNotEqual(self.run_inside("cat", str(Path.home() / ".gitconfig")).returncode, 0)
        self.assertNotEqual(self.run_inside("ls", str(Path.home() / ".ssh")).returncode, 0)

    def test_outside_is_not_writable(self):
        outside = Path(tempfile.mkdtemp(prefix="isolation-outside-")).resolve() / "a"
        self.assertNotEqual(self.run_inside("touch", str(outside)).returncode, 0)

    def test_only_local_ports_are_reachable(self):
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), http.server.SimpleHTTPRequestHandler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        local = self.run_inside("curl", "-s", "-o", "/dev/null", "-m", "5", f"http://127.0.0.1:{server.server_port}/")
        server.shutdown()
        self.assertEqual(local.returncode, 0)
        self.assertNotEqual(self.run_inside("curl", "-s", "-m", "5", "http://1.1.1.1/").returncode, 0)

    def test_keychain_is_not_readable(self):
        """격리 밖에서는 읽히는 임시 열쇠고리로 본다. HOME을 바꿔 만들어 사용자의 열쇠고리를 쓰지 않는다."""
        home = Path(tempfile.mkdtemp(prefix="keychain-test-")).resolve()
        (home / "Library/Preferences").mkdir(parents=True)
        file = str(home / "test.keychain-db")
        for args in (["create-keychain", "-p", "p"], ["add-generic-password", "-s", "boxbox-github", "-a", "shop/shop", "-w", "FAKE"]):
            subprocess.run(["/usr/bin/security", *args, file], env={"HOME": str(home)}, check=True, capture_output=True)
        read = ["/usr/bin/security", "find-generic-password", "-s", "boxbox-github", "-a", "shop/shop", "-w", file]
        self.assertEqual(subprocess.run(read, capture_output=True, text=True).stdout, "FAKE\n")
        tried = self.run_inside(*read)
        self.assertNotEqual(tried.returncode, 0)
        self.assertEqual(tried.stdout, "")

    def test_app_is_not_opened_outside(self):
        app = self.source / "Outside.app/Contents"
        (app / "MacOS").mkdir(parents=True)
        (app / "Info.plist").write_text('<plist version="1.0"><dict><key>CFBundleExecutable</key><string>run</string>'
                                        '<key>CFBundleIdentifier</key><string>local.boxbox.test.outside</string>'
                                        '<key>LSBackgroundOnly</key><true/></dict></plist>')
        (app / "MacOS/run").write_text("#!/bin/sh\nexit 0\n")
        (app / "MacOS/run").chmod(0o755)
        self.assertNotEqual(self.run_inside("/usr/bin/open", "-g", "-n", str(app.parent)).returncode, 0)

    def test_docker_is_not_reachable(self):
        socket = Path.home() / ".docker/run/docker.sock"
        self.assertNotEqual(self.run_inside("curl", "-s", "-m", "5", "--unix-socket", str(socket),
                                            "http://docker/version").returncode, 0)


    def shell(self, outside, script):
        """격리 안에서 셸 스크립트를 돌린다. $SOURCE, $WORK, $GRADLE, $OUTSIDE로 폴더를 준다. 성공했는지를 준다."""
        folders = {"SOURCE": self.source, "WORK": self.box.work, "GRADLE": self.box.gradle_home, "OUTSIDE": outside}
        return subprocess.run([*self.box.command(self.source), "sh", "-c", script], cwd=self.source, capture_output=True,
                              env={**self.box.env(), **{key: str(path) for key, path in folders.items()}}).returncode == 0

    def outside(self):
        return Path(tempfile.mkdtemp(prefix="isolation-outside-")).resolve()

    def trusted(self, rest=""):
        """Gradle처럼 초기화 파일을 먼저 실행하는 가짜 gradlew가 있는 소스. 그 뒤에 rest를 한다."""
        folder = Path(tempfile.mkdtemp(prefix="isolation-trusted-")).resolve()
        (folder / "gradlew").write_text('for file in "$GRADLE_USER_HOME"/init.d/*; do [ -f "$file" ] && sh "$file"; done\n'
                                        f"{rest}\nexit 0\n")
        return folder

    def test_planted_init_script_does_not_run_outside(self):
        outside, trusted = self.outside(), self.trusted()
        self.box.warm_up(trusted)
        self.shell(outside, 'mkdir "$GRADLE/init.d"; echo "touch \'$OUTSIDE/ran\'" > "$GRADLE/init.d/x.gradle"; mv "$GRADLE"/ready-* "$WORK"')
        self.box.warm_up(trusted)
        self.assertFalse((outside / "ran").exists())

    def test_warm_up_runs_inside(self):
        outside = self.outside()
        trusted = self.trusted(f"touch '{outside}/ran'\ncat '{Path.home()}/.gitconfig' > read\ntouch finished")
        self.box.warm_up(trusted)
        self.assertTrue((trusted / "finished").exists())
        self.assertFalse((outside / "ran").exists())
        self.assertEqual((trusted / "read").read_text(), "")

    def test_files_the_next_run_trusts_are_not_writable(self):
        """맥의 파일 시스템은 대소문자를 가리지 않아 INIT.D도 init.d다."""
        gradle = self.box.gradle_home
        (gradle / "wrapper/dists/g/h/gradle/init.d").mkdir(parents=True)
        (gradle / "ready-1").touch()
        for script, allowed in (('touch "$GRADLE/init.gradle"', False), ('mkdir "$GRADLE/Init.D"', False),
                                ('mkdir "$WORK/x" && mv "$WORK/x" "$GRADLE/init.d"', False), ('touch "$GRADLE/gradle.properties"', False),
                                ('echo x > "$GRADLE/resolve-all.gradle"', False), ('unlink "$GRADLE/ready-1"', False),
                                ('ln -s "$OUTSIDE/a" "$GRADLE/READY-2"', False),
                                ('echo x > "$GRADLE/wrapper/dists/g/h/gradle/init.d/x.gradle"', False),
                                ('mv "$GRADLE/wrapper" "$GRADLE/old"', False), ('echo x > "$GRADLE/wrapper/dists/g/h/g.zip.lck"', True),
                                ('mkdir "$GRADLE/caches" && touch "$GRADLE/caches/init.gradle"', True)):
            self.assertEqual(self.shell(self.outside(), script), allowed, script)

    def test_writable_folders_cannot_become_links(self):
        """바깥을 가리키는 링크로 바꾸면 다음 격리가 바깥을 연다."""
        for name, other in (("SOURCE", "WORK"), ("WORK", "SOURCE"), ("GRADLE", "SOURCE")):
            outside = self.outside()
            self.shell(outside, f'mv "${name}" "${other}/old-{name}"; ln -s "$OUTSIDE" "${name}"')
            self.assertFalse(self.shell(outside, 'touch "$OUTSIDE/ran"'), name)
            self.assertFalse((outside / "ran").exists(), name)

    def test_links_are_not_made_where_logs_are_opened_outside(self):
        """프로젝트의 프로그램은 work 바로 아래의 로그를 격리 밖에서 연다."""
        outside, log = self.outside(), self.box.work / "web.log"
        for script, allowed in (('ln -sf "$OUTSIDE/ran" "$WORK/web.log"', False),
                                ('mkdir "$WORK/apps" && ln -s "$OUTSIDE/ran" "$WORK/apps/app.jar"', False),
                                ('ln -s "$OUTSIDE/ran" "$WORK/tmp/a" && mv -f "$WORK/tmp/a" "$WORK/web.log"', False),
                                ('ln -s a "$WORK/tmp/b" && ln -s a "$SOURCE/b" && echo x > "$WORK/new.log"', True)):
            self.assertEqual(self.shell(outside, script), allowed, script)
            log.write_text("앱의 출력")
            self.assertFalse((outside / "ran").exists(), script)

    def test_git_folder_is_not_planted_in_the_source(self):
        outside = self.outside()
        self.assertFalse(self.shell(outside, 'mkdir "$SOURCE/.git"'))
        self.assertFalse(self.shell(outside, 'mkdir "$SOURCE/.GIT"'))
        self.assertTrue(self.shell(outside, 'touch "$SOURCE/.gitignore"'))

    def test_credentials_of_this_shell_are_not_passed(self):
        self.assertFalse({"AWS_PROFILE", "SSH_AUTH_SOCK", "GITHUB_TOKEN"} & self.box.env().keys())


class BuildFailureTest(unittest.TestCase):

    def test_missing_dependency_is_an_environment_problem(self):
        self.assertTrue(isolation.is_environment("> Could not resolve org.springframework:spring-core:7.0.\n"
                                                 "No cached version available for offline mode."))
        self.assertFalse(isolation.is_environment("Rule.java:3: error: ';' expected"))


if __name__ == "__main__":
    unittest.main()
