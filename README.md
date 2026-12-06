# iris-client-rs

Iris API 및 webhook 연동을 위한 Rust SDK 크레이트(`iris-client`) 저장소입니다. [iris-client-go](https://github.com/park285/iris-client-go) Go SDK와 동일한 HTTP/3·HMAC·webhook 계약을 구현하며, 계약 정본은 [Iris](https://github.com/park285/Iris)에 있습니다.

## 의존 방법

소비자는 Git 의존으로 `iris-client` 크레이트를 가져옵니다. Cargo는 Git 출처를 URL과 `rev` 표기로 구분하므로, 한 소비자 그래프 안의 모든 `shared-rs` 크레이트(`iris-client`가 의존하는 `httputil`, `iris-h3`, `jsonv` 포함)는 `iris-client-rs` 루트 `Cargo.toml`과 글자까지 같은 `shared-rs` `rev`를 가리켜야 같은 크레이트가 두 벌 들어오지 않습니다.

```toml
[dependencies]
iris-client = { git = "https://github.com/park285/iris-client-rs.git", rev = "<커밋 SHA>" }
iris-h3 = { git = "https://github.com/park285/shared-rs.git", rev = "<iris-client-rs의 shared-rs 커밋 SHA>" }
```

## API 및 Go SDK 대응

| Go (`iris-client-go/v6`) | Rust (`iris_client`) |
|---|---|
| `iris.NewClient`와 옵션 | `iris_client::Client::builder()`의 `base_url`, `bot_token`, `transport`, `timeout`, `h3_ca_cert_file`, `h3_server_name`, `h3_dial_guard` |
| `iris.NewH3DialGuardForBaseURL` | `iris_client::BaseUrlDialGuard::new` |
| `webhook.NewDurableHandler`, `webhook.DecodeMessage`, `webhook.MessageContext` | `iris_client::webhook::Handler::builder`, `decode_message`, `MessageContext` |
| shared-go `kakaoformat.IsOpenChat` | `iris_client::webhook::is_open_chat(room_type, room_link_id)` (방 링크 ID가 있거나 방 종류가 `O`·`o`로 시작하면 오픈채팅) |
| `webhooksign.SignRequest` | `iris_client::webhooksign::sign_request` |

전송은 `quinn`·`h3` 기반 HTTP/3이고 TLS 공급자는 `aws-lc-rs` 하나이며 키 교환은 하이브리드 양자내성 `X25519MLKEM768`을 먼저 제안합니다. HTTP/1은 loopback `GET /health`·`/ready` probe 전용입니다. 인증 epoch 발견과 갱신, `clientRequestId` 충돌과 재발급, 16 MiB 응답 한도, webhook v3 서명은 Go SDK와 같은 계약이며, `iris-client/testdata/`의 계약 벡터 4종(`iris_auth_vectors.json`, `webhook_signature_v3_vectors.json`, `webhook_payload_vectors.json`, `reply_admission_retention.json`)으로 교차 검증합니다.

답장 재발급은 `send_with_reissue(base, derive, is_pre_handoff_conflict, send)`가 맡습니다. 세대 0은 `base`를 그대로 보내고, 발급 전 충돌이면 `derive(base, 세대)`로 만든 ID로 `REPLY_REISSUE_MAX_GENERATIONS`까지 다시 보냅니다. 실패는 `ReissueFailure`의 `Rejected`, `Exhausted`, `Underivable`로 나뉩니다.

Go SDK와 다른 점은 다음과 같습니다.

- 호출별 `context`가 없습니다. 취소는 future를 drop해 이뤄지고, 시도마다 `timeout`이 적용됩니다.
- `ReplyFile`은 메모리의 `Bytes`를 보냅니다. `send_multiple_images`는 이미지를 `&[Bytes]`로 빌립니다.
- 생략 가능한 조회 값은 0·빈 문자열 대신 `Option`으로 받습니다(`Option<NonZeroU32>` 등). `get_members_with_profile_refresh`는 `profile_user_id`를 항상 보냅니다.
- `h3_ca_cert_file`은 경로(`impl Into<PathBuf>`)를 받고, 설정하지 않으면 H3 클라이언트를 만들지 않습니다.
- 서명 시각을 구할 때 시스템 시계가 Unix epoch보다 앞서면 0으로 서명하지 않고 오류를 돌려줍니다.
- webhook 수락기(admitter)가 오류를 내거나 시간을 넘기면 503과 함께 `tracing` 경고를 남깁니다. UTF-8이 아닌 헤더 값은 없는 값으로 봅니다.
- 요청에 `Accept-Encoding`·`User-Agent`를 넣지 않고, 로그는 `tracing`으로 남깁니다.
- `/reply`는 한 번만 보냅니다. 429·전송 오류 재시도는 `Error::is_retryable`과 `HttpError::retry_after`를 보는 호출부가 정합니다. `Client::close` 뒤의 오류는 `Error::is_closed()`가 참이고 `is_retryable()`은 거짓입니다.
- `Error`·`HttpError`·`TransportError`는 `std::error::Error`입니다. 표시 문구에는 자기 층의 문맥만 담고 원인은 `source()`로 잇습니다.

## 빌드와 검사

```sh
make rust
make rust-audit
bash scripts/ci/verify-tools.sh scan
```

`make rust`는 `cargo fmt` 확인, clippy 게이트, `cargo test --workspace --locked`를 실행합니다. `make rust-audit`는 `cargo audit`와 `cargo deny`를 실행합니다.

## 라이선스

Apache-2.0 (`LICENSE`, `iris-client/LICENSE`).
