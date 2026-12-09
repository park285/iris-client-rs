# 변경 이력

## 미출시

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

## v0.2.0 - 2026-12-07

- Go 내부 동작 동등성 심(shim)과 오라클을 폐기하고 Rust 네이티브 `v0.2.0` SDK로 전환함(공개 API·계약 변경).
- `error`: `Box<Node>`/`Sentinel` 힙 트리를 `thiserror` 기반 대수적 `#[non_exhaustive] ErrorKind`로 교체하고 `Error::Display` 원인 체인 출력·`chain_text` 공개·`HttpError`/`TransportError` 생성 시점 URL/본문 마스킹 및 getter 캡슐화를 적용함.
- `types`·`reply`·`media`·`multipart`: `SendOptions`를 `ReplyPayload`·`ReplyMeta`·메서드별 옵션(`TextOptions`·`ImageOptions`·`FileOptions`)으로 분리하고 `ReplyState`·`MediaKind`·`MediaChunkRequestBuilder`·`#[non_exhaustive]`·`ReplyAcceptedResponse` 필수 필드 검증·`ReplyMention` 범위 검증·`ReplyFile` 생성 시 MIME 검증·`send_with_reissue` 0세대 `base.trim()` 통일을 적용함.
- `endpoint`·`mime`·`redact`·`hmac`·`json`: 300줄 `GoUrl` 3중 파싱을 `http::Uri` 단일 패스로 대체(`%` host 거부), 3벌 MIME 파서를 RFC 9110 `tchar` `mime` 모듈로 통합, `redact_cow` 무할당 단일 패스(다중 줄 폴딩·`Bearer\t`·`signature=`·`X-Iris-Signature:` 차단), `hmac` 포트 `0` 거부 통일·스트리밍 서명, `jsonv` 0.2 단일 패스 디코딩으로 전환함.
- `dial_guard`·`transport`·`client`·`webhook`: `Duration::ZERO` 거부, `BaseUrlDialGuard` `max_stale` 상한, `h3` `Kind::Resolve` 일관 `NotSent` 분류, `http1` 호출 `deadline` 연동, `decode_typed` 16 MiB 청크 분할 독립 판정·`UnexpectedResponseBytes` 우선 검사·`size_hint` 선할당, `send` 이미지 시그니처(PNG/GIF/MP4 `ftyp` 브랜드) 정밀 판별, `webhook/handler` Shutdown TOCTOU·`biased;` 커밋 유실·`415` 전 Nonce 소진·`get_all()` 진단 우회·HTTP/1.1 Host 불일치·`EventPayload(Arc<RawJson>)` O(1) 클론을 수정함.
- 내부 `shared-rs` 의존성(`iris-shared-httputil`, `iris-shared-h3`, `iris-shared-jsonv`)을 `0.2.0`으로 갱신함. Fallback delta: none.
