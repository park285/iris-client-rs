# iris-client-rs

Iris API와 webhook v3 연동을 위한 Rust SDK 저장소입니다. 크레이트 패키지 이름은 `iris-client-rs`이고 라이브러리 이름은 `iris_client`입니다. HTTP/3·HMAC 인증·webhook v3 계약 정본은 [Iris](https://github.com/park285/Iris)에 있습니다.

## 설치

```toml
[dependencies]
iris-client-rs = "0.5.0"
```

Rust 1.101.0 이상이 필요합니다. 코드에서는 `iris_client`로 가져다 씁니다.

0.3에서 옮길 때는 `/media/chunk`에서 원본 바이트를 돌려주는 Iris를 사용하세요. `MediaChunkResponse.chunk_base64`를 디코딩하던 코드에서는 `chunk`(`bytes::Bytes`)를 바로 읽습니다. `MediaChunkResponse`는 더 이상 Serde의 `Serialize`와 `Deserialize`를 구현하지 않습니다.

```rust
use iris_client::Client;
```

## 주요 API

| 영역 | 진입점 | 설명 |
|---|---|---|
| 클라이언트 | `iris_client::Client::builder()` | `base_url`, `bot_token`, `transport`, `timeout`, `h3_ca_cert_file`, `h3_server_name`, `h3_dial_guard` 설정(`Duration::ZERO` 거부) |
| 발송 | `ReplyPayload`, `ReplyMeta`, `TextOptions`, `ImageOptions`, `FileOptions` | 메시지 종류별 타입 안전 발송(`ReplyFile::new` 생성 시 검증) |
| 상태 확인 | `Client::ping()` | `GET /ready`가 200일 때만 성공합니다. 프로세스 생존 여부만 보는 `/health`와 다릅니다. |
| 다이얼 가드 | `iris_client::BaseUrlDialGuard::new`, `DialGuardOptions` | `base_url` 기준 HTTP/3 연결 대상 제한(`max_stale` 상한 강제) |
| 웹훅 수신 | `iris_client::webhook::Handler::builder` | 서명과 본문을 검증하고 호출자가 제공한 중복 저장소와 접수기에 처리를 맡깁니다. |
| 메시지 해석 | `decode_message`, `MessageContext` | `decode_message`는 본문의 형식과 필드를 검사합니다. HTTP 헤더와 서명은 검사하지 않습니다. |
| 방 종류 판별 | `iris_client::webhook::is_open_chat(room_type, room_link_id)` | 방 링크 ID가 있거나 방 종류가 `O`·`o`로 시작하면 오픈채팅으로 판정 |
| 웹훅 서명 | `iris_client::webhooksign::sign_request`, `iris_client::webhooksign::WebhookSigner` | 한 번만 서명할 때는 `sign_request`를 호출합니다. 같은 키로 여러 요청을 보낼 때는 `WebhookSigner::new(secret)?`로 한 번 준비한 뒤 요청마다 `signer.sign_request(&mut request)?`를 호출합니다. |
| 답장 재발급 | `iris_client::send_with_reissue`, `ReplyState` | 전송 인계 전 충돌로 판정될 때만 다음 세대의 `clientRequestId`로 전송합니다. |
| 미디어 읽기 | `Client::fetch_media_chunk` | `/media/chunk`에서 최대 512 KiB의 조각을 요청하고 응답 범위와 메타데이터를 확인합니다. |

## 전송과 프로토콜 계약

API 전송은 `quinn`·`h3` 기반 HTTP/3을 사용합니다. TLS 공급자는 `aws-lc-rs` 하나이며 키 교환은 하이브리드 양자내성 `X25519MLKEM768`을 우선 제안합니다. HTTP/1.1은 loopback `GET /health`·`/ready` 상태 확인 요청에만 씁니다. [전송 계층](https://github.com/park285/iris-client-rs/blob/main/iris-client/src/transport.rs)이 두 방식에 호출별 절대 기한을 적용합니다.

[외부 크레이트 테스트](https://github.com/park285/iris-client-rs/blob/main/iris-client/tests/request_send.rs)는 방 조회, 답장 상태 조회와 메시지 전송의 `Future`가 `Send`를 충족하는지 확인합니다. 테스트에만 더 낮은 재귀 한도를 적용해 하위 전송 구현의 복잡도가 호출자의 타입 검사에 미치는 영향을 점검합니다.

[요청 서명](https://github.com/park285/iris-client-rs/blob/main/iris-client/testdata/iris_auth_vectors.json), [웹훅 v3 서명](https://github.com/park285/iris-client-rs/blob/main/iris-client/testdata/webhook_signature_v3_vectors.json), [웹훅 본문](https://github.com/park285/iris-client-rs/blob/main/iris-client/testdata/webhook_payload_vectors.json), [답장 접수 보존 기간](https://github.com/park285/iris-client-rs/blob/main/iris-client/testdata/reply_admission_retention.json)을 계약 벡터와 대조합니다. [답장 충돌 응답](https://github.com/park285/iris-client-rs/blob/main/iris-client/testdata/reply_conflicts.json)은 로컬 서버에서 받아 오류 코드가 보존되고 인계 전 실패에만 재발급이 허용되는지 확인합니다. 인증 epoch의 동시 갱신과 재발급 횟수는 Rust 테스트와 형식 검증에서 다룹니다. 응답 크기 경계는 Rust 테스트로 확인합니다.

보호 요청의 인증 epoch가 일치하지 않으면 사용한 값과 현재 캐시가 같은 경우에만 캐시를 비웁니다. 같은 호출에서 한 번까지 원래 본문과 기한으로 다시 서명합니다. 두 번째 불일치도 캐시에서 사용한 값을 지우고 오류를 반환합니다. API 서명은 디코딩한 쿼리 키의 중복을 거부합니다. 웹훅은 중복을 보존하고 인코딩한 키와 값 순으로 정렬합니다.

`WebhookSigner`는 서명 키만 재사용합니다. 요청마다 현재 본문의 해시와 타임스탬프, 새 nonce로 웹훅 v3 서명을 만듭니다. 키를 교체하면 새 키로 `WebhookSigner`를 다시 만드세요.

답장 재발급은 `send_with_reissue(base, derive, is_pre_handoff_conflict, send)`가 맡습니다. 세대 0은 `base.trim()`을 보냅니다. 인계 전 충돌이면 `derive`에 공백을 제거한 원래 ID와 다음 세대를 넘깁니다. 마지막 세대는 `REPLY_REISSUE_MAX_GENERATIONS`입니다. 실패는 `ReissueFailure`의 `Rejected`, `Exhausted`, `Underivable`로 나뉩니다.

## 0.4에서 0.5로 옮기기

`QueryRecentMessagesRequest`는 생략한 `chat_log_ids`(`None`)와 빈 목록(`Some(vec![])`)을 구분합니다. 빈 목록은 0건을 요청하며 `with_thread_id("")`도 빈 문자열 조건을 유지합니다. `after_id`와 `before_id` 필드와 메서드 대신 `with_cursor(MessageCursor::After(id))` 또는 `MessageCursor::Before(id)`를 씁니다.

```rust
use iris_client::{ClientRequestId, TextOptions};

let options = TextOptions::new().with_client_request_id(ClientRequestId::new("bot:message:123")?);
let receipt = client.send_message("123", "안녕하세요", &options).await?;
let status = client.get_reply_status(receipt.request_id()).await?;
```

모든 `send_*`의 성공값은 `ReplyReceipt`입니다. `202`, `success=true`, `delivery=queued`, 조회 가능한 `requestId`, 요청한 방과 종류를 확인합니다. 중복 접수도 인계 성공은 아닙니다. `ClientRequestId`는 발신자가 정하는 멱등성 키이고, `RequestId`는 서버가 준 조회 키입니다. 저장할 때 `receipt.into_request_id().into_string()`을 사용합니다. 응답 계약 위반(`is_invalid_reply_receipt()`)은 미접수가 아니라 결과 불명입니다.

`ReplyState::InFlight` 대신 `Preparing`, `Prepared`, `Sending`을 그대로 받습니다. 대기 여부만 필요하면 `is_pending()`을 사용하세요. `OutcomeUnknown`은 서버가 결과를 확인할 수 없다는 뜻이며 `Unknown(String)`은 아직 모르는 상태입니다. 어느 쪽도 새 ID 발급의 근거가 아닙니다.

`ReplyStatusClass`를 쓰는 코드는 컴파일돼도 동작이 달라질 수 있습니다. 0.4는 서버의 `outcome_unknown`과 모르는 상태를 모두 `Unknown`으로 분류하고 `"outcome_unknown"`으로 표시했습니다. 0.5는 `outcome_unknown`만 `OutcomeUnknown`으로 분류하며, 모르는 상태인 `Unknown`은 `"unknown"`으로 표시합니다. 결과 불명을 `ReplyStatusClass::Unknown`이나 `ReplyState::Unknown(_)`으로 처리했다면 `OutcomeUnknown`도 함께 처리하세요.

지운 `Error` 메서드는 다음과 같이 바꿉니다.

| 0.4 | 0.5 |
|---|---|
| `is_pre_handoff_client_request_id_conflict()` | `is_reissuable_reply()`. 실패 사유가 붙은 충돌에는 거짓입니다. |
| `client_request_id_conflict_code()` | `reply_conflict()`가 돌려주는 `ReplyConflict`로 구분합니다. |
| `is_unrecoverable_client_request_id_conflict()` | `reply_conflict()`의 종류를 직접 확인합니다. 모르는 409에도 `Some(ReplyConflict::Unknown)`을 돌려주므로 `is_some()`으로 대신할 수 없습니다. |

`get_reply_status`는 `impl AsRef<str>`을 받습니다. `&Arc<String>`처럼 자동 역참조에 기대던 인자는 `id.as_str()`로 넘기세요. `DialGuard`를 직접 구현하거나 웹훅 본문에 `iris-shared-h3`의 오류를 넘긴다면 이 크레이트도 0.4로 맞춰야 합니다. 버전이 다르면 `DialGuard` 구현은 컴파일되지 않고, 웹훅 본문의 시간 초과는 408 대신 400으로 응답합니다.

## 동작 세부 규칙

- 미디어의 `offset`은 0 이상 30 MiB 미만이고 실제 파일 끝보다 앞서야 합니다. `length`는 1바이트 이상 512 KiB 이하의 요청 상한입니다. 30 MiB 파일에서 끝까지 100바이트가 남은 위치에 512 KiB를 요청하면 마지막 100바이트와 `eof=true`를 받습니다.
- 호출 future를 놓으면 해당 호출의 대기가 취소됩니다. 인증 epoch 조회와 갱신, 전송, 응답 읽기는 같은 절대 기한을 사용합니다. 인증 갱신 잠금을 얻거나 하위 전송을 시작할 때 이미 기한에 도달했으면 전송을 시작하지 않고 `is_not_sent()`와 `is_deadline_exceeded()`가 모두 참인 오류를 반환합니다. 이미 시작한 전송은 이 검사로 취소하지 않습니다. 동기식 JSON 디코딩 도중에 타이머가 실행을 중단하지는 않습니다. `ClientBuilder`, `DialGuardOptions`, `HandlerBuilder`는 `Duration::ZERO`를 명시적으로 거부합니다.
- 일반 조회와 답장 성공 응답은 JSON 값과 뒤따르는 공백을 합쳐 최대 16 MiB입니다. 뒤따르는 공백은 최대 512바이트입니다. 한 프레임에서 값이 완성되면 수신 버퍼를 공유하고, 분할된 응답은 첫 프레임에서 크기 힌트로 미리 확보하는 공간을 1 MiB로 제한합니다.
- `/media/chunk`는 서명한 JSON 요청에 `200 application/octet-stream`으로 응답합니다. `X-Iris-Media` 헤더 하나에 `totalLength`, `mimeType`, `sha256`, `eof`, `mediaCount`를 담은 JSON을 보내며 상한은 1,024바이트입니다. `MediaChunkResponse.chunk`는 요청 길이 이하의 원본 `Bytes`입니다. 이전 JSON 응답과 호환되지 않으므로 Iris와 SDK를 함께 전환합니다.
- `ReplyFile`은 메모리 `Bytes`를 전송하며 생성 시 파일명·크기·MIME(`MediaContentType`)를 검증합니다. `send_multiple_images`는 이미지를 `&[Bytes]`로 빌립니다.
- 생략 가능한 조회 값은 `Option`으로 받습니다(`Option<NonZeroU32>` 등). `get_members_with_profile_refresh`는 `profile_user_id`를 항상 보냅니다.
- `h3_ca_cert_file`은 `impl Into<PathBuf>`를 받으며 설정하지 않으면 H3 클라이언트를 만들지 않습니다.
- 시스템 시계가 Unix epoch보다 앞서면 0으로 서명하지 않고 오류를 돌려줍니다.
- webhook 수락기(admitter)가 오류를 내거나 제한 시간을 넘기면 503 응답과 함께 `tracing` 경고를 남깁니다. UTF-8이 아닌 헤더 값은 없는 값으로 보며, 미인증 요청에는 `401`을 우선 반환하고 서명 검증 이후 `Content-Type` 미충족 시 Nonce를 소진하지 않고 `415`를 반환합니다.
- 요청에 `Accept-Encoding`·`User-Agent`를 자동으로 넣지 않으며 로그는 `tracing`으로 남깁니다.
- 인증 갱신은 401과 `AUTH_EPOCH_MISMATCH`가 함께 확인될 때만 허용합니다. `Error::reply_conflict()`로 409를 구분합니다. `Error::is_reissuable_reply`는 별도 사유 없는 `CLIENT_REQUEST_ID_FAILED`에만 참입니다. `RoomNotJoined`라면 `HttpError::failed_request_id()`로 원래 영수증을 확인할 수 있습니다. 이전 서버에는 사유와 ID가 없을 수 있습니다.
- `is_retryable()`은 미발신 증거가 아닙니다. `is_not_sent()`를 구분하고, 이미 접수됐을 수 있는 요청은 보존 기간 내 같은 ID와 같은 본문을 재현할 수 있을 때만 서비스 정책에 따라 재시도합니다. 502·503만으로는 새 ID를 발급하지 않습니다.
- `Client::close`가 실행되기 시작하면 모든 clone에서 새 요청을 거부하며 `Error::is_closed()`·`is_not_sent()`는 참, `is_retryable()`은 거짓입니다. HTTP/1.1 상태 확인에도 적용됩니다. 종료를 기다리는 future를 취소해도 H3 전송기 정리는 계속되며 다음 `close`가 같은 정리의 완료를 기다립니다. 정리 작업의 runtime이 종료되면 다음 runtime의 `close`가 정리를 다시 완료합니다. HTTP/1.1 종료는 runtime 없이 즉시 완료합니다. 이미 발신한 요청의 결과는 유지하며 HTTP/1.1 진행 요청의 완료를 기다리는 보장은 없습니다.
- `Error`는 `thiserror` 기반 대수적 `#[non_exhaustive] ErrorKind`를 사용하며 `Display`에 전체 원인 체인을 출력합니다(`chain_text` 재노출). `HttpError`·`TransportError`의 `url()`·`body()`는 생성 시점에 비밀 값을 마스킹해 저장합니다.

## 빌드와 검사

```sh
make rust
make rust-audit
bash scripts/ci/verify-tools.sh scan
bash scripts/ci/verify-tools.sh formal --require tla/ClientEpochRefresh --require tla/ClientShutdown --require lean/ReplyReissue
```

형식 검증은 [epoch 갱신](https://github.com/park285/iris-client-rs/blob/main/verification/tla/ClientEpochRefresh/COVERAGE.md), [종료 경합](https://github.com/park285/iris-client-rs/blob/main/verification/tla/ClientShutdown/COVERAGE.md), [답장 재발급](https://github.com/park285/iris-client-rs/blob/main/verification/lean/ReplyReissue/COVERAGE.md)을 다룹니다. 각 문서에 가정과 대조 시험을 기록했습니다.

`make rust`는 `cargo fmt` 확인, 기본·전체 기능별 `cargo clippy --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`를 실행합니다. `make rust-audit`는 `cargo audit`와 `cargo deny`를 실행합니다. PR과 깨끗한 로컬 pre-push는 안내 문서만 변경된 경우 Rust 작업을 생략합니다. SDK 소스·시험 데이터·공통 설정이 섞인 변경과 전체 실행은 작업공간 전체를 검사합니다.

## 라이선스

Apache-2.0 ([LICENSE](https://github.com/park285/iris-client-rs/blob/main/LICENSE), [iris-client/LICENSE](https://github.com/park285/iris-client-rs/blob/main/iris-client/LICENSE)).
