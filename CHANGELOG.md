# 변경 이력

## 미출시

## v0.1.3 - 2026-12-06

- 스택 CI Python 런타임 계약(`.python-version`, `.github/actions/python-runtime`, `scripts/ci/python-runner.sh`·`python-runtime.sh`, `Makefile`·`ci.yml`)을 복구함(`#4`).
- `chatbotgo` 테스트 픽스처를 `chatbotrs` 정본으로 갱신함(`#5`).
- `gate-versions.toml` 정본에 맞춰 CI `uv` 버전을 `0.13.13`으로 올림(`#6`).

## v0.1.2 - 2026-12-06

- `TransportError`의 재시도 분류에서 비재시도 센티널을 제외함(`#1`).
- 내부 의존 크레이트(`iris-shared-httputil`, `iris-shared-h3`, `iris-shared-jsonv`)를 `0.1.2`로 갱신함.

## v0.1.1 - 2026-12-06

- `crates.io` 설치 안내에 맞춰 `README.md`를 윤문하고 `Cargo.toml`의 `description`을 정정함.
- 내부 의존 크레이트(`iris-shared-httputil`, `iris-shared-h3`, `iris-shared-jsonv`)를 `0.1.1`로 갱신함.
- 문서 전용 PR에서 Rust 빌드·테스트를 건너뛰도록 CI를 최적화함.
