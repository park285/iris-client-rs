# 변경 이력

## 미출시

- 클라이언트를 닫으면 다른 복제본에서도 새 전송을 차단합니다. 이미 시작한 요청의 완료를 기다리는 동작은 추가하지 않았습니다.
- 미디어 조각 범위를 검증합니다. 인증 세대 갱신, 종료 경합과 답장 식별자 재발급을 검증하는 모델과 증명을 추가했습니다.
- **rustls 0.23.49:** `rustls`를 0.23.49로 올리고 `Cargo.toml` 하한도 같은 판으로 맞췄습니다. 0.23.45부터 TLS 1.3 서버가 HelloRetryRequest 뒤 `pre_shared_key`가 빠진 두 번째 ClientHello를 거부하던 회귀(rustls/rustls#3520)가 이 판에서 고쳐졌습니다. 이 판부터 TLS 1.3 클라이언트는 키 공유를 `X25519MLKEM768`과 `SECP384R1`로 보내고(이전 `X25519MLKEM768`·`X25519`), 서버는 클라이언트가 지원하는 그룹 가운데 가장 안전한 것을 고릅니다. 공개 API는 그대로입니다. Fallback delta: none.

## v0.3.2 - 2026-12-11

- **의존성 갱신:** `iris-shared-h3` 하한을 0.3.1로 올려, h3 0.0.8의 잘린 DATA 프레임 패닉(hyperium/h3#386)이 있는 0.3.0으로 해석되지 않게 했습니다. 시험용 `h3`·`h3-quinn`을 0.0.9·0.0.12로, `iris-shared-httputil` 하한을 0.2.1로 올리고 호환 범위 의존성(`hyper` 1.13.1, `hyper-util` 0.1.22, `rcgen` 0.14.12 등)을 갱신했습니다. 공개 API는 그대로입니다. Fallback delta: none.
- **Go 퇴역 잔재 정리:** 메타에서 동기화하는 ast-grep 규칙 `.ast-grep/rules/no-comments.yml`에서 Go 블록(`no-comments-go`)을 지웠습니다. Fallback delta: none.
- **전환 뒤 남은 검사·Go 문구 정리:** `scripts/ci/cargo-clippy-gate.py`의 파일 800줄 한도를 지웠습니다. `hmac`·`webhooksign`·`client/exchange`·`error`의 Go `fmt.Errorf`식 중복 오류 접두를 한 번만 붙이도록 줄였습니다. 오류 문구와 JSON 필드 순서를 문자열로 고정하던 시험은 `ErrorKind`와 구조화 메서드(`is_transport`, `is_not_sent`, `is_deadline_exceeded`, `is_retryable`), `serde_json::Value` 비교로 바꿨습니다. 소비자(hololive-bot, chat-bot-rs, iris-console)는 오류 문자열이 아니라 구조화 메서드만 씁니다. 와이어 JSON, HMAC v3·웹훅 서명 계약은 그대로이고 오류의 `Display` 문구만 짧아졌습니다. Fallback delta: none.

## v0.3.1 - 2026-12-09

- `deps`: 잠금 파일의 serde·serde_core·serde_derive를 yank된 1.0.229에서 1.0.230으로, `iris-shared-httputil`을 0.2.1로 올림. Fallback delta: none.
- **서명 계산과 웹훅 서명 비교의 aws-lc-rs 고정 비용 축소:** `Transcript::sign`과 `WebhookTranscript::sign`이 정규화한 서명 입력을 한 버퍼에 모아 HMAC에 한 번 넣습니다(x86_64 웹훅 서명 558→495ns, 요청 서명 357→341ns). `webhook` 핸들러는 길이가 공개된 본문 해시와 서명 hex를 `aws_lc_rs::constant_time::verify_slices_are_equal`로 직접 비교해, 비교마다 HMAC 블라인딩 두 번을 하던 `httputil::constant_time_eq` 호출을 없앴습니다(x86_64 비교 한 번당 약 446ns). 상태 조회를 포함한 GET 요청은 오류 메시지에 쓸 URL을 요청마다 미리 만들지 않고 전송이 실패했을 때만 만듭니다(오류 문자열은 같음). 서명 값과 수락·거절 판정은 같습니다. Fallback delta: none.
- **웹훅 서명 헤더 복사 제거:** `webhook` 핸들러가 서명 헤더 5개(시각·nonce·서명·본문 해시·메시지 ID)를 요청마다 `String`으로 복사하지 않고 요청 헤더를 빌려 쓰며, nonce 중복 확인 키를 할당 한 번으로 만듭니다(요청 1건당 할당 6개 감소, 재지 않음). nonce 키 문자열과 판정은 같습니다. Fallback delta: none.
- **`dial_guard` 시험의 간헐 실패 수정:** DNS 갱신 실패 경고를 내는 시험이 셋인데 그중 하나만 tracing 구독자를 설치해, 병렬 실행 때 경고 callsite가 구독자 없는 스레드에서 먼저 등록되면 `Interest::never`로 굳어 경고 수집 시험이 실패했습니다(변경 전 코드에서 8스레드 200회 중 114회 실패). 경고를 내는 시험마다 수집 구독자를 설치해 300회 연속 통과했습니다. Fallback delta: none.
- **Go lint 규칙 제거:** Go 퇴역에 따라 메타에서 동기화하던 ast-grep 규칙 `.ast-grep/rules/no-real-sleep-in-go-tests.yml`을 지웠습니다. Fallback delta: none.

## v0.3.0 - 2026-12-07

- `iris-shared-h3` `0.3.0`으로 올려 `DialGuard` 가드 통합 및 스트림 개방 뒤 본문 포함 `POST` 재시도 차단, `load_trust_anchors` CA 검증(`CA:TRUE` + `keyCertSign`)을 반영함(공개 `iris-shared-h3` 재노출 타입 MINOR 범프).
- HTTP/3 응답 헤더 상한·트레일러·리다이렉트 거부 마스킹·`webhook` body 타임아웃·nonce 검사 테스트 결정성을 보강하고 검증 자산(`verify-tools.sh`)을 동기화함. Fallback delta: none.
