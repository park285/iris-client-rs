# 인증 epoch 동시 갱신

같은 클라이언트의 동시 요청이 이미 교체한 캐시를 오래된 오류로 다시 지우지 않아야 한다. 그렇지 않으면 일제히 인증 정보를 다시 조회하거나 이미 전송한 본문이 잘못 재전송될 수 있다.

## 모델과 구현

경로는 `iris-client/src/` 아래다. `client.rs`의 클론은 `client/state.rs`의 `Inner`와 epoch 캐시를 공유한다.

| 전이 | 코드와 관찰 기준 |
|---|---|
| `Lookup`, `Acquire` | `client/epoch.rs`의 `auth_epoch`가 캐시를 읽고 비어 있으면 로딩 잠금을 기다린다. 잠금을 얻고 캐시를 다시 검사한다. `SingleLoader`는 진행 중인 조회 수를 세고 `ReuseLoadedEpoch`는 이미 채워진 캐시에서 대기자가 새 조회를 시작하는지 검사한다. |
| `Store`, `Stop` | `fetch_auth_epoch`가 조회한 값을 저장하고 잠금을 놓는다. 실패·취소는 대기 또는 조회 중에도 종료할 수 있다. 서버가 바뀌는 동안 앞선 값의 조회가 완료될 수 있다. |
| `Authorize`, `Send`, `Respond` | `client/request.rs`의 `sign`, `client/exchange.rs`의 `dispatch`와 `execute`, `client/state.rs`의 `Epoch::forget`에 대응합니다. 유효하게 서명한 요청에 대한 401과 정확한 `AUTH_EPOCH_MISMATCH` 조합을 `mismatch`로 둡니다. 다른 401과 나머지 종결 결과를 구별합니다. |
| 서버 교체와 시간 진행 | epoch 1부터 단조 증가시킨다. 시각 0·1·2는 기한 1의 전·경계·후다. `SameRequestAndDeadline`은 최초 ID·본문 토큰·절대 기한을 비교한다. 모든 비동기 작업이 기한에 정확히 중단된다는 주장은 하지 않는다. |

`LateMismatchKeepsNewEpoch`와 `MismatchEvictsUsedEpoch`는 캐시 갱신 직후를 관찰한다.
두 번째 불일치 때에도 사용한 값은 지워야 한다.
`RefreshNeedsMismatch`와 `AtMostOneRefresh`는 갱신 허가와 실제 발신 횟수를 각각 본다.
한 SDK 호출에서 최초 발신을 포함해 두 번까지 허용한다.

종료 표식 설정은 캐시 조회, 대기자의 잠금 획득, 재서명과 최종 발신 허가 사이에 일어날 수 있다.
`ClosedBlocksNewWork`는 종료를 관측한 뒤 시작하는 새 조회와 발신 허가를 금지한다.
이미 허가된 호출은 이후 발신할 수 있다.
첫 불일치로 `execute`에서 재서명을 요청할 때도 `sign`이 종료 여부를 다시 검사합니다.
대기 중 취소와 종료에 따른 중단은 `Stop`으로 합친다.

`FirstMismatchRequestsRefresh`는 첫 번째 유효한 불일치 응답을 처리하면 재서명을 요청하는지 본다.
기존의 갱신 횟수 상한만으로는 갱신을 완전히 생략하는 결함을 잡을 수 없었다.
`TerminalKeepsCache`는 불일치가 아닌 응답이 캐시를 그대로 두는지 검사한다.

## 결과와 반증

`Signed`는 서명에 사용한 epoch와 원래 `Call`, 절대 기한을 함께 보관합니다.
`execute`는 정확한 불일치마다 `Epoch::forget`을 호출하고 최초 한 번만 같은 본문과 기한으로 다시 서명합니다.
`transport.rs`의 `Transport::send`는 인증 조회와 보호 요청 각각에 원래 기한을 적용합니다.
전송용 본문을 소비해도 원본 `Chunks`는 `Call`에 남습니다.
실제 본문은 `client/tests/support.rs`에서 서명 대상 문자열을 독립적으로 조립해 대조합니다.
웹훅 저장 기한은 이 모델에서 다루지 않습니다.

| 설정 | 요청 수·시작 캐시·서버 교체 상한 | 생성 / 고유 / 깊이 |
|---|---|---|
| `ClientEpochRefresh.cfg` | 2개, 없음, 1회 | 12,424 / 3,438 / 25 |
| `ConcurrentRefresh.cfg` | 3개, epoch 1, 1회 | 246,490 / 53,244 / 31 |
| `RepeatedMismatch.cfg` | 1개, epoch 1, 2회 | 971 / 306 / 16 |
| `ColdRotation.cfg` | 3개, 없음, 2회 | 1,258,133 / 253,626 / 36 |

`PermissionBeforeDeadline`은 `Lookup`, `Acquire`, `Authorize`가 허용한 가장 최근 시각이 요청 기한보다 앞서는지 검사합니다.
`auth_epoch`는 조회 전과 로딩 잠금을 얻은 직후, `Transport::send`는 하위 전송을 시작하기 직전에 `check_send_deadline`을 실행합니다.
허가와 실제 송신은 별개입니다.
이미 하위 전송에 넘긴 요청은 기한이 지나도 미발신으로 단정하지 않습니다.

수정 전에는 기한에 도달해도 바로 준비된 작업이 타이머보다 먼저 완료될 수 있었습니다.
`deadline_after_signing_prevents_dispatch`는 로컬 HTTP/3 연결을 준비하고 서명 뒤 가상 시각을 기한으로 이동합니다.
수정 전의 서버는 POST를 한 건 받았고 수정 후에는 인증 조회만 한 건 받았습니다.
`an_expired_waiter_does_not_accept_a_just_cached_epoch`는 잠금 대기 중 기한이 지난 경우 새 캐시 값을 보존하고 대기자에게 미발신 오류를 반환하는지 확인합니다.
기존의 `SameRequestAndDeadline`은 기한 값의 변경만 검사하므로 이 문제를 검출하지 못했습니다.

임시 사본에서 세 전이의 시간 조건을 하나씩 지우고 기본 설정을 실행했습니다. 세 번 모두 시각 1에 허가가 발생해 `PermissionBeforeDeadline` 위반으로 종료 12를 확인했습니다. 조회를 허가한 반례는 3상태, 잠금 획득은 4상태, 최종 허가는 6상태였습니다.

정상 설정 네 개는 대기 상태 0개로 종료 0이다. 아래 변형은 각각 해당 불변식에서 종료 12였다.

| 변형 | 위반한 불변식 |
|---|---|
| `SkipRefresh`, `ForgetOnTerminal` | 각각 `FirstMismatchRequestsRefresh`, `TerminalKeepsCache` |
| `LoadAfterClose`, `RetryAfterClose` | 각각 종료 뒤 새 조회와 재발신을 허가해 `ClosedBlocksNewWork` 위반 |
| `NoLoadLock`, `SkipCacheRecheck` | 각각 `SingleLoader`, `ReuseLoadedEpoch` |
| `ForgetNewer`, `KeepSecond` | 각각 `LateMismatchKeepsNewEpoch`, `MismatchEvictsUsedEpoch` |
| `Any401`, `RefreshTwice` | 각각 `RefreshNeedsMismatch`, `AtMostOneRefresh` |
| `RenewDeadline`, `ReplaceBody`, `ReplaceId` | `SameRequestAndDeadline` |

`ForgetNewer`의 반례는 두 요청이 epoch 1을 쓴 뒤 먼저 실패한 요청이 2를 저장하고, 늦은 실패가 2를 지우는 순서다.
실제 `forget`은 저장값과 사용값이 같을 때만 지운다.
`late_epoch_error_cannot_evict_the_refreshed_value`는 로컬 서버에서 늦은 응답을 보류했다가 다른 요청이 성공한 뒤 풀어 총 조회 2회와 발신 4회를 확인한다.
`refresh_replays_every_protected_body_under_the_next_epoch`는 실제 본문·Content-Type과 서명 변경을 검사한다.

구현 시험 `repeated_restart_refreshes_once_and_forgets_the_epoch`는 같은 캐시를 공유하는 클론으로 두 번째 호출을 시작한다.
두 번째 오류에서 캐시를 지우지 않는 임시 Rust 구현으로 재생했다.
매 호출마다 새 클라이언트를 만들던 이전 시험은 통과했고, 수정한 시험은 다섯 번째 요청이 조회가 아닌 점을 검출했다.
`unrelated_refusal_preserves_the_cached_epoch`는 불일치로 볼 수 없는 일곱 응답에서 다음 호출도 같은 캐시를 쓰는지 확인한다.
`close_while_waiting_for_a_mismatch_prevents_rediscovery`는 응답을 보류한 채 다른 클론을 종료하면 최초 조회와 발신 이후 새 요청이 없는지 확인한다.

서명 알고리즘, H3 내부 연결 재시도, HTTP 오류 본문 파싱, 실제 전달과 재발급 세대는 제외한다. 인증 거절이 실제 발송보다 앞선다는 전제는 Iris 서버 시험이 맡는다.

```sh
TLC_WORKERS=2 bash scripts/ci/verify-tools.sh formal
cargo test --locked -p iris-client-rs --lib -- client::epoch::tests:: client::tests::epoch:: client::tests::outcome::
```

동기화 커밋: 1c2562ac29df69f02bbb81528a8e75db4c14cfbd. 이 커밋의 구현과 회귀 테스트를 현재 검증 파일의 기준으로 삼았습니다. `seal.sha256`은 검토한 소스와 설정, Tokio·H3 버전을 감시합니다.

Tokio 1.55.1과 `iris-shared-h3` 0.4.1에서 `dispatch` 직전의 종료 검사와 원래 요청 기한이 유지됩니다.
H3에서 처리되지 않은 요청을 새 연결로 한 번 더 보내는 조건은 0.3.5부터 0.4.1까지 같습니다. 이 절차는 인증 갱신이 아니며, 인증 불일치로 다시 서명하는 횟수는 여전히 최대 한 번입니다.
인증 갱신·종료 상태와 네트워크 전송 전 확인의 순서와 모델의 가정은 유지됩니다.
이 모델은 내부 런타임에서 연쇄적으로 발생한 패닉을 다루지 않습니다.

`client.rs`의 `ClientBuilder`는 토큰을 `Zeroizing<String>`으로 보관해 해제할 때 메모리에서 지웁니다. 서명, 인증 갱신, 재발급과 종료의 순서와 조건은 바뀌지 않아 모델과 증명을 고치지 않았습니다.

`error/http.rs`는 오류 본문 전체에서 비밀을 가린 뒤 512바이트 안의 문자 경계에서 자릅니다. 오류 코드, 사유와 요청 ID는 `client/exchange.rs`가 자르기 전의 본문에서 따로 읽으므로 재발급 판정과 인증 갱신 조건은 바뀌지 않습니다.
