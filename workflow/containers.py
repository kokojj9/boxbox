"""이 도구가 띄운 컨테이너의 정리. 이름이나 표시로 이 도구의 것임을 아는 컨테이너만 지운다.

- 테스트용(docker_gate.py): 만든 프로그램의 번호(PID)를 LABEL로 붙인다. 강제로 끝난 실행이 남긴 것은 다음 실행이 지운다.
- 앱 실행 확인용: 검사마다 다시 쓴다. 마지막 검사 뒤 IDLE_SECONDS 동안 쓰지 않으면 watch가 지운다. 이름과 APP_LABEL이 둘 다 맞아야 지운다.
"""
import contextlib
import fcntl
import os
import subprocess
import time

LABEL, APP_LABEL = "boxbox.pid", "boxbox.app"
IDLE_SECONDS = 30 * 60


def alive(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        pass
    return True


def leftovers(listing):
    """"컨테이너 번호, PID" 줄에서 만든 프로그램이 이미 끝난 컨테이너. PID를 읽을 수 없으면 건드리지 않는다."""
    rows = [line.split() for line in listing.splitlines()]
    return [row[0] for row in rows if len(row) == 2 and row[1].isdigit() and not alive(int(row[1]))]


def named(listing, names):
    """"컨테이너 번호, 이름" 줄에서 이름이 똑같은 것."""
    rows = [line.split() for line in listing.splitlines()]
    return [row[0] for row in rows if len(row) == 2 and row[1] in names]


def labeled(label, field):
    return subprocess.run(["docker", "ps", "-a", "--filter", f"label={label}", "--format", f"{{{{.ID}}}} {field}"],
                          capture_output=True, text=True).stdout


def remove(*ids):
    """익명 볼륨도 함께 지운다."""
    if ids:
        subprocess.run(["docker", "rm", "-f", "-v", *ids], capture_output=True)


def remove_leftovers():
    remove(*leftovers(labeled(LABEL, f'{{{{.Label "{LABEL}"}}}}')))


def remove_app(project, *names):
    """이 프로젝트의 앱 실행 확인이 띄운 컨테이너."""
    remove(*named(labeled(f"{APP_LABEL}={project}", "{{.Names}}"), names))


def touch(work):
    """앱 실행 확인용 컨테이너를 지금 쓴다고 남긴다."""
    (work / "used").touch()


def watch(work, seconds, remove_services, poll=60):
    """마지막 사용 뒤 seconds가 지나면 remove_services를 부르고 끝난다. 검사는 work/lock을 잡고 돌므로 도는 동안에는 지우지 않는다."""
    with contextlib.suppress(FileNotFoundError), (work / "idle.lock").open("w") as mine:
        try:
            fcntl.flock(mine, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return  # 먼저 뜬 것이 지켜보고 있다.
        while True:
            left = (work / "used").stat().st_mtime + seconds - time.time()
            if left > 0:
                time.sleep(min(left, poll))
                continue
            with (work / "lock").open("w") as lock:
                try:
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    time.sleep(poll)
                    continue
                if (work / "used").stat().st_mtime + seconds > time.time():
                    continue
                remove_services()
                return
