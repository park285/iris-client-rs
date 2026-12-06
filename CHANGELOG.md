# 변경 이력

## 미출시

- **스택 CI Python 런타임 계약 복구:** `.python-version`(3.15.2), `.github/actions/python-runtime`, `scripts/ci/python-runner.sh`·`python-runtime.sh`를 추가하고 `Makefile`과 `.github/workflows/ci.yml`이 고정된 Python 런타임을 사용하도록 연결했습니다. Fallback delta: none.

## v0.1.2 - 2026-12-06

- `TransportError`의 재시도 분류에서 비재시도 센티널을 제외함(`#1`).
- 내부 의존 크레이트(`iris-shared-httputil`, `iris-shared-h3`, `iris-shared-jsonv`)를 `0.1.2`로 갱신함.

## v0.1.1 - 2026-12-06

- `crates.io` 설치 안내에 맞춰 `README.md`를 윤문하고 `Cargo.toml`의 `description`을 정정함.
- 내부 의존 크레이트(`iris-shared-httputil`, `iris-shared-h3`, `iris-shared-jsonv`)를 `0.1.1`로 갱신함.
- 문서 전용 PR에서 Rust 빌드·테스트를 건너뛰도록 CI를 최적화함.

## v0.1.0 - 2026-12-06

- `iris-client-rs` 크레이트를 `crates.io`에 최초 게시함.

- `iris-client-go`(`c27c3da`)에 공존하던 Rust 크레이트 `iris-client`와 계약 테스트 벡터(`iris-client/testdata/`)를 독립 저장소 `iris-client-rs`로 분리함. `shared-rs` 핀은 `fe84b26`을 유지함.
