"""프로젝트 설정. 프로젝트마다 다른 것은 모두 그 저장소의 project.json과 그 옆의 파일에 있다.

project.json의 항목
  name            프로젝트 이름(영문 소문자, 숫자, -). 작업 폴더와 캐시의 이름으로 쓴다
  editable        AI가 고쳐도 되는 파일의 정규식(저장소 기준 경로)
  addable         AI가 새로 만들어도 되는 파일의 정규식. editable에 더한다
  module          경로에서 Gradle 프로젝트를 찾는 정규식. 이름 붙은 그룹 module이 있어야 한다
  hidden          AI에게 보이지 않을 폴더와 파일(저장소 기준 경로). 검사와 기대값, 커밋된 비밀 파일
  dependencies    의존성을 모두 받고 컴파일하는 Gradle 작업
  docker_images   테스트가 띄워도 되는 컨테이너 이미지
  test_runner     테스트 실행 제한 스크립트. 원래 저장소 폴더 기준 경로이고, 없으면 ./gradlew를 그대로 쓴다
  app_check       앱을 띄워 확인하는 프로그램(project.json 기준 경로)
  guide           AI에게 줄 프로젝트 안내: 프레임워크, 설계 패턴, 의존성, 고칠 수 있는 범위(project.json 기준 경로)
  target_branch   AI가 병합할 수 있는 브랜치
  required_checks 병합 전에 성공해야 하는 CI 작업
"""
import json
import re
import subprocess
import tempfile
from dataclasses import dataclass
from pathlib import Path

HERE = Path(__file__).resolve().parent


@dataclass(frozen=True)
class Project:
    name: str
    root: Path
    editable: re.Pattern
    addable: re.Pattern
    module: re.Pattern
    hidden: tuple
    dependencies: tuple
    docker_images: tuple
    test_runner: Path | None
    app_check: Path
    guide: str
    target_branch: str
    required_checks: tuple

    @property
    def work(self):
        return Path(tempfile.gettempdir()).resolve() / "boxbox" / self.name

    @property
    def gradle_home(self):
        """이 도구만 쓰는 Gradle 폴더. AI가 고친 소스의 빌드가 평소 쓰는 ~/.gradle을 바꾸지 못하게 한다."""
        return Path.home() / "Library/Caches/boxbox" / self.name / "gradle"

    def gradle_project(self, path):
        match = self.module.match(str(path))
        return f":{match['module']}" if match else None

    def prompt(self, name):
        """공통 지시문에 프로젝트 안내를 붙인다."""
        return (HERE / "prompts" / f"{name}.md").read_text() + "\n# 이 프로젝트\n\n" + self.guide


def load(path):
    path = Path(path).resolve()
    values = json.loads(path.read_text())

    def git(*args):
        return subprocess.run(["git", "-C", str(path.parent), "rev-parse", "--path-format=absolute", *args], check=True,
                              capture_output=True, text=True).stdout.strip()
    runner = values.get("test_runner") and Path(git("--git-common-dir")).parent / values["test_runner"]
    return Project(
        name=values["name"], root=Path(git("--show-toplevel")), editable=re.compile(values["editable"]),
        addable=re.compile(values["addable"]), module=re.compile(values["module"]), hidden=tuple(values["hidden"]),
        dependencies=tuple(values["dependencies"]), docker_images=tuple(values["docker_images"]),
        test_runner=runner if runner and runner.exists() else None, app_check=path.parent / values["app_check"],
        guide=(path.parent / values["guide"]).read_text(), target_branch=values["target_branch"],
        required_checks=tuple(values["required_checks"]))
