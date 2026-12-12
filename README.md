# iris-client-rs

Iris API와 webhook v3 연동을 위한 Rust SDK 저장소입니다. 크레이트 패키지 이름은 `iris-client-rs`이고 라이브러리 이름은 `iris_client`입니다. HTTP/3·HMAC 인증·webhook v3 계약 정본은 [Iris](https://github.com/park285/Iris)에 있습니다.

## 설치

```toml
[dependencies]
iris-client-rs = "0.3.2"
```

위 예시는 두 봇이 사용하던 레지스트리 버전입니다. 종료 후 전송 거부와 미디어 범위 검사는 0.3.2 이후 변경입니다. 코드에서는 `iris_client`로 가져다 씁니다.

```rust
use iris_client::Client;
```

## 주요 API

| 영역 | 진입점 | 설명 |
|---|---|---|
| 클라이언트 | `iris_client::Client::builder()` | `base_url`, `bot_token`, `transport`, `timeout`, `h3_ca_cert_file`, `h3_server_name`, `h3_dial_guard` 설정(`Duration::ZERO` 거부) |
| 발송 | `ReplyPayload`, `ReplyMeta`, `TextOptions`, `ImageOptions`, `FileOptions` | 메시지 종류별 타입 안전 발송(`ReplyFile::new` 생성 시 검증) |
| 다이얼 가드 | `iris_client::BaseUrlDialGuard::new`, `DialGuardOptions` | `base_url` 기준 HTTP/3 연결 대상 제한(`max_stale` 상한 강제) |
| 웹훅 수신 | `iris_client::webhook::Handler::builder`, `decode_message`, `MessageContext` | 내구성 있는 웹훅 처리와 `Arc<RawJson>` 기반 메시지 디코딩 |
| 방 종류 판별 | `iris_client::webhook::is_open_chat(room_type, room_link_id)` | 방 링크 ID가 있거나 방 종류가 `O`·`o`로 시작하면 오픈채팅으로 판정 |
| 웹훅 서명 | `iris_client::webhooksign::sign_request` | 스트리밍 무할당 webhook v3 요청 서명 생성 |
| 답장 재발급 | `iris_client::send_with_reissue`, `ReplyState` | 발급 전 `clientRequestId` 충돌 시 세대별 ID 재발급 전송 |
| 미디어 읽기 | `Client::fetch_media_chunk` | `/media/chunk`에서 최대 512 KiB의 조각을 요청하고 응답 범위와 메타데이터를 확인합니다. |

## 전송과 프로토콜 계약

API 전송은 `quinn`·`h3` 기반 HTTP/3을 사용합니다. TLS 공급자는 `aws-lc-rs` 하나이며 키 교환은 하이브리드 양자내성 `X25519MLKEM768`을 우선 제안합니다. HTTP/1.1은 loopback `GET /health`·`/ready` 상태 확인 요청에만 쓰며 호출별 `deadline`을 따릅니다.

인증 epoch 발견과 갱신, `clientRequestId` 충돌과 재발급, 16 MiB 응답 한도, webhook v3 서명은 `iris-client/testdata/`의 계약 벡터 4종(`iris_auth_vectors.json`, `webhook_signature_v3_vectors.json`, `webhook_payload_vectors.json`, `reply_admission_retention.json`)으로 검증합니다.

답장 재발급은 `send_with_reissue(base, derive, is_pre_handoff_conflict, send)`가 맡습니다. 세대 0은 `base.trim()`을 보내고 발급 전 충돌이 나면 `derive(base, 세대)`로 만든 ID로 `REPLY_REISSUE_MAX_GENERATIONS`까지 다시 시도합니다. 실패는 `ReissueFailure`의 `Rejected`, `Exhausted`, `Underivable`로 나뉩니다.

## 동작 세부 규칙

- 미디어의 `offset`은 0 이상 30 MiB 미만이고 실제 파일 끝보다 앞서야 합니다. `length`는 1바이트 이상 512 KiB 이하의 요청 상한입니다. 30 MiB 파일에서 끝까지 100바이트가 남은 위치에 512 KiB를 요청하면 마지막 100바이트와 `eof=true`를 받습니다.
- 요청 취소는 별도 컨텍스트 대신 future를 drop해 처리하며 호출마다 `timeout` 기반 단일 `deadline`을 epoch 탐색·갱신·전송·응답 디코드 전체에 공유합니다. `ClientBuilder`, `DialGuardOptions`, `HandlerBuilder`는 `Duration::ZERO`를 명시적으로 거부합니다.
- `ReplyFile`은 메모리 `Bytes`를 전송하며 생성 시 파일명·크기·MIME(`MediaContentType`)를 검증합니다. `send_multiple_images`는 이미지를 `&[Bytes]`로 빌립니다.
- 생략 가능한 조회 값은 `Option`으로 받습니다(`Option<NonZeroU32>` 등). `get_members_with_profile_refresh`는 `profile_user_id`를 항상 보냅니다.
- `h3_ca_cert_file`은 `impl Into<PathBuf>`를 받으며 설정하지 않으면 H3 클라이언트를 만들지 않습니다.
- 시스템 시계가 Unix epoch보다 앞서면 0으로 서명하지 않고 오류를 돌려줍니다.
- webhook 수락기(admitter)가 오류를 내거나 제한 시간을 넘기면 503 응답과 함께 `tracing` 경고를 남깁니다. UTF-8이 아닌 헤더 값은 없는 값으로 보며, 미인증 요청에는 `401`을 우선 반환하고 서명 검증 이후 `Content-Type` 미충족 시 Nonce를 소진하지 않고 `415`를 반환합니다.
- 요청에 `Accept-Encoding`·`User-Agent`를 자동으로 넣지 않으며 로그는 `tracing`으로 남깁니다.
- `/reply`에서 401과 `AUTH_EPOCH_MISMATCH`가 함께 확인되면 최초 기한 안에서 같은 요청을 한 번만 재서명해 전송합니다. 새 ID를 사용하는 재발급은 표준 판정 기준으로 409와 `CLIENT_REQUEST_ID_FAILED`가 함께 확인될 때만 진행합니다. 429 응답이나 전송 오류 재시도는 `Error::is_retryable`과 `HttpError::retry_after()`를 보는 호출부가 정합니다.
- `Client::close`가 실행되기 시작하면 모든 clone에서 새 요청을 거부하며 `Error::is_closed()`·`is_not_sent()`는 참, `is_retryable()`은 거짓입니다. HTTP/1.1 상태 확인에도 적용됩니다. 종료를 기다리는 future를 취소해도 H3 전송기 정리는 계속되며 다음 `close`가 같은 정리의 완료를 기다립니다. 정리 작업의 runtime이 종료되면 다음 runtime의 `close`가 정리를 다시 완료합니다. HTTP/1.1 종료는 runtime 없이 즉시 완료합니다. 이미 발신한 요청의 결과는 유지하며 HTTP/1.1 진행 요청의 완료를 기다리는 보장은 없습니다.
- `Error`는 `thiserror` 기반 대수적 `#[non_exhaustive] ErrorKind`를 사용하며 `Display`에 전체 원인 체인을 출력합니다(`chain_text` 재노출). `HttpError`·`TransportError`의 `url()`·`body()`는 생성 시점에 비밀 값을 마스킹해 저장합니다.

## 빌드와 검사

```sh
make rust
make rust-audit
bash scripts/ci/verify-tools.sh scan
bash scripts/ci/verify-tools.sh formal --require tla/ClientEpochRefresh --require tla/ClientShutdown --require lean/ReplyReissue
```

형식 검증은 [epoch 갱신](verification/tla/ClientEpochRefresh/COVERAGE.md), [종료 경합](verification/tla/ClientShutdown/COVERAGE.md), [답장 재발급](verification/lean/ReplyReissue/COVERAGE.md)을 다룹니다. 각 문서에 가정과 대조 시험을 기록했습니다.

`make rust`는 `cargo fmt` 확인, clippy 게이트, `cargo test --workspace --locked`를 실행합니다. `make rust-audit`는 `cargo audit`와 `cargo deny`를 실행합니다. PR과 깨끗한 로컬 pre-push는 안내 문서만 변경된 경우 Rust 작업을 생략합니다. SDK 소스·시험 데이터·공통 설정이 섞인 변경과 전체 실행은 작업공간 전체를 검사합니다.

## 라이선스

Apache-2.0 ([LICENSE](LICENSE), [iris-client/LICENSE](iris-client/LICENSE)).
