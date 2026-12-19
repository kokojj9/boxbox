# Boxbox

사용법, 역할 구분, 저장 위치는 `README.md`에 있다.

## 코드 규칙

- 이 폴더에는 특정 프로젝트의 이름, 경로, 업무 규칙을 넣지 않는다. 프로젝트마다 다른 것은 각 저장소의 `tools/boxbox/`에 둔다. `project.rs`의 테스트는 `src/`와 지시문에 개인 폴더의 경로가 없는지 검사한다
- 순서는 `src/fix.rs`, 합격 조건은 `src/gates.rs`가 정한다. AI의 답으로 관문을 건너뛰게 하지 않는다
- 코드를 고쳐도 나아지지 않는 실패는 `Fault::Environment`다. 코드 문제로 알리면 멀쩡한 코드를 고치게 된다
- 단계를 더하면 `journal::once`로 감싼다. 끊겼다 이어 가도 같은 결과가 나와야 한다
- 무거운 실행은 `machine::heavy` 안에서 한다. 프로젝트 안의 잠금보다 먼저 잡는다
- 지우는 코드는 이 도구가 만들었다는 표시나 이름을 먼저 확인한다
- `workflow/`의 Python 4개는 Python으로 만든 앱 실행 확인이 쓴다. 같은 이름의 Rust 파일을 고치면 함께 맞춘다
- 지시문(`workflow/prompts/`)을 고치면 시험을 다시 한다

## 작업 순서

- 실패하는 테스트를 먼저 쓴다. 실제 프로그램으로도 한 번 돌려 본다
- `cargo fmt`, `cargo clippy --all-targets`(경고 0), `cargo test`, `cargo build --release`, `boxbox install`
- `PATH=/opt/homebrew/opt/rustup/bin:$PATH`, `CARGO_TARGET_DIR=~/Library/Caches/boxbox/target`
- 커밋 메시지는 개조식으로 쓴다. 제목은 `종류: 내용`, 본문은 바뀐 동작만 3줄 안쪽
