"""AI가 고친 소스를 빌드하고 실행하는 격리. 홈 폴더와 열쇠고리를 읽지 못하고, 소스와 작업 폴더에만 쓰고, 이 맥의 포트에만 접속한다.
격리 밖에서 다른 프로그램을 띄우지 못하고, 작업 화면의 포트(4870, web.rs의 PORT)에는 접속하지 못한다.

쓸 수 있는 폴더의 파일은 고친 코드가 바꿨을 수 있다. 격리 밖에서 실행하지 않는다. 다음 실행이 믿는 자리는 그 폴더 안이라도 쓰지 못하게 한다."""
import hashlib
import os
import re
import subprocess
from pathlib import Path


class EnvironmentProblem(Exception):
    """코드를 고쳐도 나아지지 않는 실패."""


def is_environment(output):
    return bool(re.search(r"Could not (resolve|download|GET)|No cached version|UnknownHostException|No space left", output))


# 테스트까지 인터넷 없이 돌리려고 모든 의존성을 받아 두는 Gradle 작업.
RESOLVE_ALL = """allprojects { tasks.register('resolveAll') { doLast {
    configurations.findAll { it.canBeResolved }.each { it.resolve() } } } }
"""


# gradle_home 바로 아래에서 다음 실행이 믿는 이름의 앞부분. 초기화 파일, 설정, 의존성을 받았다는 표시, 받는 스크립트다.
TRUSTED = ("init.", "gradle.properties", "ready-", "resolve-all.gradle")


def escaped(text):
    """샌드박스의 정규식에 넣을 글. 글자, 숫자, 경로에 흔한 것 말고는 []에 넣어 그대로 맞춘다."""
    return re.sub(r"[^\w/-]", lambda found: f"[{found[0]}]", str(text))


def any_case(text):
    """맥의 파일 시스템은 대소문자를 가리지 않아 INIT.D를 만들면 init.d로도 열린다."""
    return "".join(f"[{letter.lower()}{letter.upper()}]" if letter.isalpha() else escaped(letter) for letter in text)


class Isolation:
    def __init__(self, project):
        self.project, self.work, self.gradle_home = project, project.work, project.gradle_home
        for folder in (self.work / "home", self.work / "tmp", self.gradle_home):
            folder.mkdir(parents=True, exist_ok=True)

    def command(self, source):
        """명령 앞에 붙이는 샌드박스."""
        return self._sandbox(source)

    def _sandbox(self, source, fetching=False):
        """fetching이면 의존성을 받는 격리다. 인터넷에 접속하고 Gradle 배포본을 푸는 것만 더 할 수 있다.

        쓸 수 있는 폴더 안에서도 막는 것
        - 폴더 자체를 옮기거나 링크로 바꾸기. 다음 격리가 링크를 따라가 바깥을 연다
        - work의 링크(home과 tmp는 둔다). 프로젝트의 프로그램이 로그와 사본을 격리 밖에서 쓴다
        - 소스의 .git. 그 폴더에서 도는 격리 밖의 git에게 프로그램을 실행시킬 수 있다
        - gradle_home의 TRUSTED와 Gradle 배포본. 배포본은 잠금 파일(.lck)만 쓴다
        """
        source, work, gradle = (Path(item).resolve() for item in (source, self.work, self.gradle_home))
        writable = " ".join(f'(subpath "{item}")' for item in (source, work, gradle))
        trusted = "|".join(any_case(name) for name in TRUSTED)
        if fetching:
            distribution, internet = "", '(allow network-outbound (remote ip "*:*") (literal "/private/var/run/mDNSResponder"))'
        else:
            distribution, internet = (f'(deny file-write* (subpath "{gradle}/wrapper"))'
                                      f'(allow file-write* (regex #"^{escaped(gradle)}/wrapper/dists/[^/]+/[^/]+/[^/]+[.]lck$"))'), ""
        return ["sandbox-exec", "-p", f"""(version 1)(allow default)
(deny file-read-data (subpath "{Path.home()}"))(allow file-read-data {writable})
(deny mach-lookup (global-name "com.apple.SecurityServer"))(deny job-creation lsopen appleevent-send)
(deny file-write*)(allow file-write* {writable} (subpath "/dev"))
(deny file-write-unlink file-write-create (literal "{source}") (literal "{work}") (literal "{work}/home") (literal "{work}/tmp") (literal "{gradle}"))
(deny file-write-create (require-all (vnode-type SYMLINK) (subpath "{work}")
 (require-not (subpath "{work}/home")) (require-not (subpath "{work}/tmp"))))
(deny file-write* (regex #"^{escaped(source)}/{any_case('.git')}(/|$)") (regex #"^{escaped(gradle)}/({trusted})")){distribution}
(deny network*)(allow network-bind network-inbound (local ip "localhost:*"))(allow network-outbound (remote ip "localhost:*")){internet}
(deny network-outbound (remote ip "localhost:4870"))"""]

    def env(self, **values):
        """부모 환경의 운영 접속 값이 섞이지 않게 필요한 것만 넘긴다."""
        env = {key: os.environ[key] for key in ("PATH", "JAVA_HOME", "LANG") if key in os.environ}
        return {**env, "HOME": str(self.work / "home"), "TMPDIR": str(self.work / "tmp"),
                "GRADLE_USER_HOME": str(self.gradle_home),
                "JAVA_TOOL_OPTIONS": f"-XX:ActiveProcessorCount=2 -Djava.io.tmpdir={self.work / 'tmp'}"
                                     f" -Duser.home={self.work / 'home'}", **values}

    def warm_up(self, trusted):
        """의존성을 한 번 받아 둔다. 다른 격리는 인터넷을 쓰지 못한다. 믿을 수 있는 소스에만 쓴다.
        소스는 믿어도 gradle_home은 앞 작업의 고친 코드가 썼던 곳이라, 받는 Gradle도 격리 안에서 돌린다."""
        digest = hashlib.sha256()
        for path in sorted([*trusted.rglob("*.gradle"), trusted / "gradle/wrapper/gradle-wrapper.properties"]):
            if path.is_file():
                digest.update(path.read_bytes())
        marker = self.gradle_home / f"ready-{digest.hexdigest()[:16]}"
        if marker.exists():
            return
        script = self.gradle_home / "resolve-all.gradle"
        script.write_text(RESOLVE_ALL)
        result = subprocess.run([*self._sandbox(trusted, fetching=True), "sh", "./gradlew", "--no-daemon", "-q",
                                 "--init-script", str(script), "resolveAll", *self.project.dependencies], cwd=trusted, env=self.env(), capture_output=True, text=True)
        if result.returncode:
            raise EnvironmentProblem(f"의존성을 받지 못했습니다: {result.stderr.strip()[-400:]}")
        marker.touch()
