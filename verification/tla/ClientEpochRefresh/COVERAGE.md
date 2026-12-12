# 인증 epoch 동시 갱신

같은 클라이언트의 동시 요청이 이미 교체한 캐시를 오래된 오류로 다시 지우지 않아야 한다. 그렇지 않으면 일제히 인증 정보를 다시 조회하거나 이미 전송한 본문이 잘못 재전송될 수 있다.

## 모델과 구현

경로는 `iris-client/src/` 아래다. `client.rs`의 클론은 같은 `Inner`를 공유한다.

| 전이 | 코드와 관찰 기준 |
|---|---|
| `Lookup`, `Acquire` | `client/epoch.rs`의 `auth_epoch`가 캐시를 읽고 비어 있으면 로딩 잠금을 기다린다. 잠금을 얻고 캐시를 다시 검사한다. `SingleLoader`는 진행 중인 조회 수를 세고 `ReuseLoadedEpoch`는 이미 채워진 캐시에서 대기자가 새 조회를 시작하는지 검사한다. |
| `Store`, `Stop` | `fetch_auth_epoch`가 조회한 값을 저장하고 잠금을 놓는다. 실패·취소는 대기 또는 조회 중에도 종료할 수 있다. 서버가 바뀌는 동안 앞선 값의 조회가 완료될 수 있다. |
| `Send`, `Respond` | `client/exchange.rs`의 `sign`, `dispatch`, `execute`와 `client/epoch.rs`의 `should_refresh`, `forget`이다. 유효하게 서명한 요청에 대한 401과 정확한 `AUTH_EPOCH_MISMATCH` 조합을 `mismatch`로 둔다. 다른 401과 나머지 종결 결과를 구별한다. |
| 서버 교체와 시간 진행 | epoch 1부터 단조 증가시킨다. 시각 0·1·2는 기한 1의 전·경계·후다. `SameRequestAndDeadline`은 최초 ID·본문 토큰·절대 기한을 비교한다. 모든 비동기 작업이 기한에 정확히 중단된다는 주장은 하지 않는다. |

`LateMismatchKeepsNewEpoch`와 `MismatchEvictsUsedEpoch`는 캐시 갱신 직후를 관찰한다. 두 번째 불일치 때에도 사용한 값은 지워야 한다. `RefreshNeedsMismatch`와 `AtMostOneRefresh`는 갱신 허가와 실제 발신 횟수를 각각 본다. 한 SDK 호출에서 최초 발신을 포함해 두 번까지 허용한다.

## 결과와 반증

| 설정 | 요청 수·시작 캐시·서버 교체 상한 | 생성 / 고유 / 깊이 |
|---|---|---|
| `ClientEpochRefresh.cfg` | 2개, 없음, 1회 | 4,360 / 1,359 / 20 |
| `ConcurrentRefresh.cfg` | 3개, epoch 1, 1회 | 75,313 / 17,802 / 24 |
| `RepeatedMismatch.cfg` | 1개, epoch 1, 2회 | 371 / 135 / 13 |

정상 설정 세 개는 대기 상태 0개로 종료 0이다. 아래 변형은 각각 해당 불변식에서 종료 12였다.

| 변형 | 위반한 불변식 |
|---|---|
| `NoLoadLock`, `SkipCacheRecheck` | 각각 `SingleLoader`, `ReuseLoadedEpoch` |
| `ForgetNewer`, `KeepSecond` | 각각 `LateMismatchKeepsNewEpoch`, `MismatchEvictsUsedEpoch` |
| `Any401`, `RefreshTwice` | 각각 `RefreshNeedsMismatch`, `AtMostOneRefresh` |
| `RenewDeadline`, `ReplaceBody`, `ReplaceId` | `SameRequestAndDeadline` |

`ForgetNewer`의 반례는 두 요청이 epoch 1을 쓴 뒤 먼저 실패한 요청이 2를 저장하고, 늦은 실패가 2를 지우는 순서다. 실제 `forget`은 저장값과 사용값이 같을 때만 지운다. `late_epoch_error_cannot_evict_the_refreshed_value`는 로컬 서버에서 늦은 응답을 보류했다가 다른 요청이 성공한 뒤 풀어 총 조회 2회와 발신 4회를 확인한다. `refresh_replays_every_protected_body_under_the_next_epoch`는 실제 본문·Content-Type과 서명 변경을 검사한다.

서명 알고리즘, H3 내부 연결 재시도, HTTP 오류 본문 파싱, 실제 전달과 재발급 세대는 제외한다. 인증 거절이 실제 발송보다 앞선다는 전제는 Iris 서버 시험이 맡는다.

```sh
TLC_WORKERS=2 bash scripts/ci/verify-tools.sh formal
cargo test --locked -p iris-client-rs --lib -- client::tests::epoch:: client::tests::outcome::
```

동기화 커밋: 73e6391750d666a86550fceea32f4d3ac741e4f8. 구현과 함께 이 변경에서 추가한 대조 시험도 검토했다. `seal.sha256`은 검토한 소스와 설정, Tokio·H3 버전을 감시한다.
