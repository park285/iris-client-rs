# 변경 이력

## 미출시

- **호환성 변경(웹훅):** `HandlerBuilder::max_body_bytes(0)`은 이제 `build()`에서 오류를 반환합니다. 전에는 기본값 1 MiB로 조용히 바꿨습니다. 기본값은 `webhook::DEFAULT_MAX_BODY_BYTES`로 공개합니다.
- `redact`와 `redact_cow`가 URL의 `사용자:비밀번호@`와 `token`·`key` 같은 쿼리 값도 가립니다. 쿼리 이름 목록은 `iris-shared-logging`과 같습니다. 오류 본문은 512바이트로 자르기 전에 가리므로 잘린 자리에 비밀번호 일부가 남지 않습니다.
- `ClientBuilder`와 웹훅 `HandlerBuilder`는 보관하던 토큰을 해제할 때 메모리에서 지웁니다.
- 내부 구현과 시험을 Rust 1.101 표준 API(`assert_matches!` 등)로 정리했습니다. 공개 API와 동작은 같습니다.
- 제품 파일의 시험 전용 재수출을 제거하고 관련 시험을 소유 모듈로 옮겼습니다. 공개 API와 동작은 같습니다.
- 요청 ID, 응답, 오류, 전송 모듈의 소유 관계를 정리해 서로 참조하던 모듈을 나눴습니다. 공개 API와 동작은 같습니다.

## v0.5.0 - 2026-12-30

- **호환성 변경(발송):** 멱등성 키는 `ClientRequestId`로 받고, `send_*`는 방·종류와 202 접수를 확인한 `ReplyReceipt`를 반환합니다. `get_reply_status`는 `impl AsRef<str>`을 받습니다.
- **호환성 변경(답장 상태):** `ReplyState::InFlight`를 `Preparing`, `Prepared`, `Sending`으로 나누고 `OutcomeUnknown`을 더했습니다. `ReplyStatusClass`도 결과 불명을 `OutcomeUnknown`으로 분류하며 `Unknown`의 표시값은 `"outcome_unknown"`에서 `"unknown"`으로 바뀝니다. 기존 코드가 컴파일돼도 결과 불명이 `_` 분기로 빠질 수 있으니 확인하세요.
- **호환성 변경(충돌):** `Error::reply_conflict()`로 충돌을 구분하며 방 미참여나 알 수 없는 사유에는 새 ID를 발급하지 않습니다. `client_request_id_conflict_code`, `is_pre_handoff_client_request_id_conflict`, `is_unrecoverable_client_request_id_conflict`를 지웠습니다. 바꾸는 방법은 README에 있습니다.
- **호환성 변경(메시지 조회):** `after_id`와 `before_id` 대신 `MessageCursor`로 한 방향만 지정합니다. `chat_log_ids`는 `Option<Vec<String>>`이며 빈 ID 목록과 빈 스레드 조건이 생략되지 않습니다.
- `iris-shared-h3` 0.4.1을 서버 기능 없이 사용합니다. 헤더나 본문을 보내다 요청을 취소하면 HTTP/3 스트림을 재설정하므로 Iris가 잘린 요청을 끝난 요청으로 받지 않습니다. 인증서 검증 방식은 그대로입니다. `DialGuard`와 웹훅 본문 오류에 이 크레이트의 타입을 쓰므로, 한 프로그램에서 직접 쓴다면 같은 0.4 버전으로 맞추세요.

## v0.4.0 - 2026-12-26

- **호환성 변경:** `/media/chunk`가 원본 바이트와 `X-Iris-Media` 헤더를 반환하는 Iris가 필요합니다. `MediaChunkResponse.chunk_base64` 대신 `chunk`(`bytes::Bytes`)를 사용하세요. 응답 타입에서 Serde 직렬화·역직렬화 구현을 제거했습니다. `Content-Length`가 중복되거나 실제 수신 길이와 다르면 거절합니다.
- 최소 Rust 버전은 1.101.0입니다.
- 같은 키로 웹훅을 여러 번 보낼 때 `webhooksign::WebhookSigner`로 서명 키를 재사용할 수 있습니다. 기존 `webhooksign::sign_request`도 그대로 쓸 수 있습니다.
- 짧은 답장과 이미지 묶음을 준비하고 웹훅을 검증·해석할 때 중간 복사를 줄였습니다. 일반 응답에서 첫 JSON 값의 끝을 찾을 때는 16바이트씩 검사합니다.
- DNS 갱신 작업이 실행 전에 취소돼도 다음 요청이 다시 조회할 수 있습니다. HTTP/3 전송 시간 초과는 `ErrorKind::DeadlineExceeded`로 반환합니다.
- `iris-shared-h3` 0.3.5와 `iris-shared-httputil` 0.2.3을 적용해 긴 본문을 처리할 때 다른 요청도 진행할 수 있습니다. `iris-shared-jsonv` 0.2.2는 방문자가 타입 오류를 처리한 값도 올바른 JSON인지 검사합니다.
- 인증 갱신 횟수와 요청 기한, 답장 ID 재발급 조건은 그대로입니다. 같은 요청 ID로 다시 보낼 때 이전 실패와 결과 미확인, 본문 불일치를 구분하는 규칙을 Iris와 같은 사례로 검사합니다.

## v0.3.6 - 2026-12-20

- `iris-shared-h3` 최소 버전을 0.3.4로 올리고 `cc` 1.15.0·`smallvec` 1.16.7을 반영했습니다.
- 미디어 청크의 Base64 길이·형식 검증을 마지막 4바이트만 디코딩하는 정규 문자 스캔으로 바꿔 중간 버퍼 복사를 없애고, 모든 ASCII 치환·부분 입력 회귀 시험을 추가했습니다.
