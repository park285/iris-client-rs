# 변경 이력

## 미출시

## v0.2.0 - 2026-12-07

- Go 내부 동작 동등성 심(shim)과 오라클을 폐기하고 Rust 네이티브 `v0.2.0` SDK로 전환함(공개 API·계약 변경).
- `error`: `Box<Node>`/`Sentinel` 힙 트리를 `thiserror` 기반 대수적 `#[non_exhaustive] ErrorKind`로 교체하고 `Error::Display` 원인 체인 출력·`chain_text` 공개·`HttpError`/`TransportError` 생성 시점 URL/본문 마스킹 및 getter 캡슐화를 적용함.
- `types`·`reply`·`media`·`multipart`: `SendOptions`를 `ReplyPayload`·`ReplyMeta`·메서드별 옵션(`TextOptions`·`ImageOptions`·`FileOptions`)으로 분리하고 `ReplyState`·`MediaKind`·`MediaChunkRequestBuilder`·`#[non_exhaustive]`·`ReplyAcceptedResponse` 필수 필드 검증·`ReplyMention` 범위 검증·`ReplyFile` 생성 시 MIME 검증·`send_with_reissue` 0세대 `base.trim()` 통일을 적용함.
- `endpoint`·`mime`·`redact`·`hmac`·`json`: 300줄 `GoUrl` 3중 파싱을 `http::Uri` 단일 패스로 대체(`%` host 거부), 3벌 MIME 파서를 RFC 9110 `tchar` `mime` 모듈로 통합, `redact_cow` 무할당 단일 패스(다중 줄 폴딩·`Bearer\t`·`signature=`·`X-Iris-Signature:` 차단), `hmac` 포트 `0` 거부 통일·스트리밍 서명, `jsonv` 0.2 단일 패스 디코딩으로 전환함.
- `dial_guard`·`transport`·`client`·`webhook`: `Duration::ZERO` 거부, `BaseUrlDialGuard` `max_stale` 상한, `h3` `Kind::Resolve` 일관 `NotSent` 분류, `http1` 호출 `deadline` 연동, `decode_typed` 16 MiB 청크 분할 독립 판정·`UnexpectedResponseBytes` 우선 검사·`size_hint` 선할당, `send` 이미지 시그니처(PNG/GIF/MP4 `ftyp` 브랜드) 정밀 판별, `webhook/handler` Shutdown TOCTOU·`biased;` 커밋 유실·`415` 전 Nonce 소진·`get_all()` 진단 우회·HTTP/1.1 Host 불일치·`EventPayload(Arc<RawJson>)` O(1) 클론을 수정함.
- 내부 `shared-rs` 의존성(`iris-shared-httputil`, `iris-shared-h3`, `iris-shared-jsonv`)을 `0.2.0`으로 갱신함. Fallback delta: none.

## v0.1.3 - 2026-12-06

- 스택 CI Python 런타임 계약(`.python-version`, `.github/actions/python-runtime`, `scripts/ci/python-runner.sh`·`python-runtime.sh`, `Makefile`·`ci.yml`)을 복구함(`#4`).
- `chatbotgo` 테스트 픽스처를 `chatbotrs` 정본으로 갱신함(`#5`).
- `gate-versions.toml` 정본에 맞춰 CI `uv` 버전을 `0.13.13`으로 올림(`#6`).

## v0.1.2 - 2026-12-06

- `TransportError`의 재시도 분류에서 비재시도 센티널을 제외함(`#1`).
- 내부 의존 크레이트(`iris-shared-httputil`, `iris-shared-h3`, `iris-shared-jsonv`)를 `0.1.2`로 갱신함.
