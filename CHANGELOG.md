# 변경 이력

## 미출시

## v0.3.4 - 2026-12-13

- `iris-shared-h3` 최소 버전을 0.3.2로 올렸습니다.

- 웹훅 서명과 JSON 콘텐츠 유형을 본문 수신 전에 검사합니다. 본문 해시가 일치해야 중복 검사를 진행합니다.
- 웹훅 핸들러 빌더에 `without_admit_timeout`, `without_nonce_timeout`을 추가해 자체 커밋 경계를 가진 저장소가 외부 중복 타임아웃을 끌 수 있습니다.

- Tokio 1.54.2, aws-lc-rs 1.20.0을 반영하고 CI에 Python 3.15.3을 사용합니다.

## v0.3.3 - 2026-12-12

- 클라이언트를 닫으면 다른 복제본에서도 새 전송을 차단합니다. 이미 시작한 요청의 완료를 기다리는 동작은 추가하지 않았습니다.
- 미디어 조각 범위를 검증합니다. 인증 세대 갱신, 종료 경합과 답장 식별자 재발급을 검증하는 모델과 증명을 추가했습니다.
- **rustls 0.23.49:** `rustls`를 0.23.49로 올리고 `Cargo.toml` 하한도 같은 판으로 맞췄습니다. 0.23.45부터 TLS 1.3 서버가 HelloRetryRequest 뒤 `pre_shared_key`가 빠진 두 번째 ClientHello를 거부하던 회귀(rustls/rustls#3520)가 이 판에서 고쳐졌습니다. 이 판부터 TLS 1.3 클라이언트는 키 공유를 `X25519MLKEM768`과 `SECP384R1`로 보내고(이전 `X25519MLKEM768`·`X25519`), 서버는 클라이언트가 지원하는 그룹 가운데 가장 안전한 것을 고릅니다. 공개 API는 그대로입니다. Fallback delta: none.

## v0.3.2 - 2026-12-11

- **의존성 갱신:** `iris-shared-h3` 하한을 0.3.1로 올려, h3 0.0.8의 잘린 DATA 프레임 패닉(hyperium/h3#386)이 있는 0.3.0으로 해석되지 않게 했습니다. 시험용 `h3`·`h3-quinn`을 0.0.9·0.0.12로, `iris-shared-httputil` 하한을 0.2.1로 올리고 호환 범위 의존성(`hyper` 1.13.1, `hyper-util` 0.1.22, `rcgen` 0.14.12 등)을 갱신했습니다. 공개 API는 그대로입니다. Fallback delta: none.
- **Go 퇴역 잔재 정리:** 메타에서 동기화하는 ast-grep 규칙 `.ast-grep/rules/no-comments.yml`에서 Go 블록(`no-comments-go`)을 지웠습니다. Fallback delta: none.
- **전환 뒤 남은 검사·Go 문구 정리:** `scripts/ci/cargo-clippy-gate.py`의 파일 800줄 한도를 지웠습니다. `hmac`·`webhooksign`·`client/exchange`·`error`의 Go `fmt.Errorf`식 중복 오류 접두를 한 번만 붙이도록 줄였습니다. 오류 문구와 JSON 필드 순서를 문자열로 고정하던 시험은 `ErrorKind`와 구조화 메서드(`is_transport`, `is_not_sent`, `is_deadline_exceeded`, `is_retryable`), `serde_json::Value` 비교로 바꿨습니다. 소비자(hololive-bot, chat-bot-rs, iris-console)는 오류 문자열이 아니라 구조화 메서드만 씁니다. 와이어 JSON, HMAC v3·웹훅 서명 계약은 그대로이고 오류의 `Display` 문구만 짧아졌습니다. Fallback delta: none.
