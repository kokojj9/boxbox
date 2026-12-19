"""소스 사본과 변경. 사본은 저장소 밖에 만들고 .git과 검사 폴더를 넣지 않는다.

실행 폴더의 사본은 한 건에 0.6GB쯤이다. 통과한 실행은 끝날 때, 나머지는 KEEP_DAYS가 지난 뒤 다음 실행이 지운다. 로그와 결과 파일은 남긴다.
"""
import difflib
import filecmp
import io
import re
import shutil
import subprocess
import tarfile
import time
from pathlib import Path

GENERATED = re.compile(r"(^|/)(build|\.gradle)/")
RUN_MARK, KEEP_DAYS = ".boxbox-run", 3
SCREENS = "screens"  # 실행이 끝나도 남기는 폴더(받아들인 수정의 고치기 전후 화면)


class SourceError(Exception):
    pass


def git(repo, *args):
    return subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True).stdout


def copy_source(repo, revision, target, hidden=()):
    """커밋의 파일만 꺼낸다. hidden은 저장소 기준 경로이고, 폴더면 그 아래를 모두 뺀다. 저장소 안에 두면 상위 폴더의 결함 기록이 보이므로 거절한다."""
    repo, target = Path(repo).resolve(), Path(target).resolve()
    common = Path(git(repo, "rev-parse", "--path-format=absolute", "--git-common-dir").decode().strip()).resolve().parent
    if target.is_relative_to(repo) or target.is_relative_to(common):
        raise SourceError(f"사본을 저장소 안에 둘 수 없습니다: {target}")
    target.mkdir(parents=True)
    with tarfile.open(fileobj=io.BytesIO(git(repo, "archive", "--format=tar", revision))) as archive:
        archive.extractall(target, [member for member in archive if not any(
            member.name == name or member.name.startswith(f"{name}/") for name in hidden)], filter="data")


def mark_run(run):
    """이 도구가 만든 실행 폴더라는 표시. 표시가 없는 폴더는 지우지 않는다."""
    run.mkdir(parents=True, exist_ok=True)
    (run / RUN_MARK).touch()


def drop_copies(run):
    """실행 폴더 바로 아래의 폴더(소스 사본과 빌드 결과)를 지운다. 남기는 화면(SCREENS)은 둔다."""
    if not (run / RUN_MARK).is_file():
        raise SourceError(f"이 도구가 만든 실행 폴더가 아닙니다: {run}")
    for folder in run.iterdir():
        if folder.is_dir() and not folder.is_symlink() and folder.name != SCREENS:
            shutil.rmtree(folder, ignore_errors=True)


def drop_expired(work_dir):
    for mark in Path(work_dir).glob(f"*/{RUN_MARK}"):
        if time.time() - mark.stat().st_mtime > KEEP_DAYS * 86400:
            drop_copies(mark.parent)


def apply(folder, patch):
    """저장소가 아닌 사본에 패치를 붙인다."""
    subprocess.run(["git", "apply", "--whitespace=nowarn", str(patch.resolve())], cwd=folder, check=True,
                   env={"PATH": "/usr/bin:/bin:/opt/homebrew/bin", "GIT_CEILING_DIRECTORIES": str(folder.parent)})


def files(root):
    names = {path.relative_to(root).as_posix(): path for path in root.rglob("*") if path.is_symlink() or path.is_file()}
    return {name: path for name, path in names.items() if not GENERATED.search(name)}


def forbidden_changes(project, base, source):
    """허용하지 않은 변경의 경로. 바뀐 것, 새로 만든 것, 지운 것, 심볼릭 링크를 모두 본다."""
    before, after = files(base), files(source)
    found = []
    for name in sorted(before.keys() | after.keys()):
        if name in after and after[name].is_symlink():
            found.append(name)
        elif name not in before:
            if not (project.editable.match(name) or project.addable.match(name)):
                found.append(name)
        elif ((name not in after or not filecmp.cmp(before[name], after[name], shallow=False))
              and not project.editable.match(name)):
            found.append(name)
    return found


def changed_files(base, source):
    before = {name: path.read_bytes() for name, path in files(base).items() if path.is_file()}
    after = {name: path.read_bytes() for name, path in files(source).items() if path.is_file()}
    return {name: (before.get(name, b""), after.get(name, b"")) for name in sorted(before.keys() | after.keys())
            if before.get(name) != after.get(name)}


def diff_text(base, source):
    parts = []
    for name, (old, new) in changed_files(base, source).items():
        parts += difflib.unified_diff(old.decode(errors="replace").splitlines(), new.decode(errors="replace").splitlines(),
                                      f"a/{name}", f"b/{name}", lineterm="")
    return "\n".join(parts)


def added_tests(project, base, source):
    """새 테스트 파일 → (Gradle 프로젝트, 클래스 이름)."""
    found = {}
    for name in changed_files(base, source):
        match = re.search(r"/src/test/java/(.+)\.java$", name)
        if match and project.addable.match(name) and not (base / name).exists():
            found[name] = (project.gradle_project(name), match[1].replace("/", "."))
    return found
