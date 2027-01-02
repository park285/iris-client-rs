# 답장 재발급의 종결과 호출 이력

결과 불명이나 영구 충돌에서 다음 세대 ID를 발급하면 같은 발화를 중복 전송할 수 있다. 반대로 ID 생성 실패를 무시하면 실패한 세대와 원인이 사라진다.

| 구현 경계 | 증명 |
|---|---|
| `iris-client/src/error.rs`의 `reply_conflict`, `is_reissuable_reply`와 `error/http.rs` | `conflict_exact`은 표준 판정이 409와 정확한 `CLIENT_REQUEST_ID_FAILED`, 실패 사유 없음의 조합과 동치임을 보인다. `reason_blocks_reissue`는 사유가 있으면 세대를 올리지 못함을 보인다. |
| `iris-client/src/reply.rs`의 `send_with_reissue` | `run_valid`는 모든 결과열에 대해 실행 이력이 `Valid`의 종결 또는 진행 규칙을 따른다는 것을 보인다. 다음 단계에는 직전의 정해진 충돌과 파생 성공이 모두 필요하다. 실패 세대, 수락 영수증, 소진 오류와 파생 실패의 두 원인을 보존한다. |
| 같은 함수의 세대 증가 | `Valid.generations`는 임의의 시작 세대에서 호출 번호가 연속이고 호출 수가 남은 세대 예산 + 1 이하임을 증명한다. `max_three`는 세대 0과 예산 2에 적용한다. |
| `has_reissue_suffix`, `reissued_client_request_id`, `receipt.rs`의 `validate_client_request_id`와 `request_id_byte` | `suffix_distinct`, `candidate_length`, `reissue_exact`, `no_nested_suffix`는 허용된 두 접미사의 구별, 후보 길이 8~160과 원본 길이 5~157의 대응, 허용 문자와 접미사 중첩 거절을 다룬다. |

`standard_trace`는 표준 파생 함수를 실제 루프의 `Valid`에 연결한다.
호출 이력은 원본, 원본과 `:r1`, 원본과 `:r1`과 `:r2` 중 하나다.
`standard_ids_unique`는 이 이력에서 ID가 중복되지 않음을 증명한다.
생성에 실패하면 더 짧은 이력에서 멈춘다.
파생 실패 원인의 종류는 이 증명에서 한 값으로 추상화했다.

`dispatch_bound`와 `max_six`는 세대별 콜백마다 보호 요청을 한 번 호출하고 인증 갱신으로 한 번까지 재발신한다는 가정에서 최대 6회라는 상한을 증명한다.
갱신 여부는 세대별 불리언이며 전송 전 실패는 1회로 과대계상할 수 있다.
실제 갱신 상한은 [ClientEpochRefresh](../../tla/ClientEpochRefresh/COVERAGE.md)와 대조한다.
별도 epoch 조회나 전송 계층 내부의 재연결은 이 횟수에 포함되지 않는다.

`client/exchange.rs`가 완전한 오류 본문에서 해석한 값만 증명의 입력입니다. 올바르지 않은 `reason`이나 `requestId`는 재발급 가능한 코드로 넘기지 않습니다. 방 미참여와 미래의 사유, 잘못된 본문, 202 영수증 검증은 `client/tests/outcome.rs`와 서버 계약 벡터가 확인합니다.

입력 ID는 공백 제거가 끝난 바이트열이며 세대 0은 파생 검사를 거치지 않는다.
`Bool`은 유효한 파생 세대 1·2를 구분한다.
세대 범위 밖의 오류 종류, Unicode 공백 처리 및 Rust 문자열 파싱은 실제 시험에서 확인한다.
전송 함수는 세대와 ID에 대한 결과, 파생 함수는 고정 원본을 캡처한 세대별 결과다.
`pending`은 아직 반환되지 않은 콜백을 포함하는 접두사다.
콜백의 종료, 임의의 외부 판정 함수, 영속 본문 재현, 메시지 전달이나 해시 무충돌은 보장하지 않는다.

`client/request.rs`의 `Signed`와 `client/exchange.rs`의 `execute`는 한 세대 안에서만 본문과 기한을 재사용합니다.
`send_with_reissue`가 다음 세대를 선택하는 조건과 `validate_client_request_id`의 바이트 검사는 유지됩니다.
세대별 한 번의 인증 갱신을 세대 재발급으로 계산하지 않습니다.

## 실행과 반증

```sh
bash scripts/ci/verify-tools.sh formal
cargo test --locked -p iris-client-rs --lib -- reply::tests:: error::tests::client_request_id_conflict_predicates h3_refresh_and_reissue_have_separate_budgets
```

Lean 4.37.1에서 빌드와 168개 선언의 공리 감사를 통과했다.
`every_reissue_trace_stops_at_the_first_terminal_result`는 실제 함수에 7종 결과의 3단계 조합 343개를 입력하고 첫 종결 위치와 실제 호출 ID·세대·오류를 대조한다.
`h3_refresh_and_reissue_have_separate_budgets`는 로컬 H3 서버에서 401, 409, 401, 409, 401, 202 순서로 응답했다.
epoch 조회 4회와 발신 6회, 같은 세대의 본문 일치 및 서로 다른 epoch의 서명, 세 세대의 ID를 확인했다.
별도 시험으로 0~161바이트 원본과 두 세대, 숫자 접미사, 두 번째 파생 실패를 확인했다.

저장소 밖 복사본에서 `lake build --wfail`로 여덟 변형이 각각 종료 1로 실패했다.
HTTP 상태 또는 충돌 코드를 바꾸면 `conflict_exact`, 세대 건너뛰기·파생 실패 세대 오류·소진 후 추가 호출은 `run_valid`, 접미사 동일화는 `suffix_distinct`, 길이 상한 축소와 중첩 허용은 `reissue_exact`에서 막혔다.

추가로 두 번째 파생에 첫 번째 접미사를 재사용하면 `standard_trace`가, 갱신한 세대의 발신을 3회로 늘리면 `dispatch_bound`가 각각 종료 1로 실패했다.

동기화 커밋: c2bb6be1cc6dab2b6c21f9e1fe863c9d3e6df7b5. 이 커밋의 구현과 회귀 테스트를 현재 검증 파일의 기준으로 삼았습니다. `seal.sha256`은 구현·오라클·증명·Lake 설정과 도구 핀을 감시합니다.

`client.rs`의 `ClientBuilder`는 토큰을 `Zeroizing<String>`으로 보관해 해제할 때 메모리에서 지웁니다. 서명, 인증 갱신, 재발급과 종료의 순서와 조건은 바뀌지 않아 모델과 증명을 고치지 않았습니다.

`error/http.rs`는 오류 본문 전체에서 비밀을 가린 뒤 512바이트 안의 문자 경계에서 자릅니다. 오류 코드, 사유와 요청 ID는 `client/exchange.rs`가 자르기 전의 본문에서 따로 읽으므로 재발급 판정과 인증 갱신 조건은 바뀌지 않습니다.
