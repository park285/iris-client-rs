# 클라이언트 종료와 발신 허가

종료 이후에 새 작업을 허가하거나, 기다리던 호출자가 사라졌다는 이유로 정리 작업을 중복 실행하면 클론들이 서로 다른 종료 결과를 보게 된다. 이미 발신한 결과를 미발송으로 바꾸면 잘못 재시도할 수 있다.

## 모델과 구현

클론 두 개가 각각 요청 한 번과 종료 한 번을 수행한다. H3에서는 정리 작업을 실행하는 런타임이 한 번 중단될 수 있다. HTTP/1.1 설정은 정리 작업을 생성하지 않는다.

| 전이 | 대응하는 `iris-client/src/` 코드 |
|---|---|
| `Check` | `client/state.rs`의 `Inner::check_open`, `client/request.rs`의 `check_probe_route`, `client/epoch.rs`의 로딩 잠금 획득 직후 검사와 `client/exchange.rs`의 `dispatch` 진입 검사를 포함합니다. `client/send.rs` 등 각 진입점의 반복 검사는 첫 단계로 묶습니다. |
| `Dispatch`, `Return` | 마지막 허가와 실제 호출, 반환을 분리한다. 허가 이후 종료가 끼어들 수 있다. 실제 전송 결과가 실패일 수도 있다. `PreserveDispatchedResult`는 관측된 결과를 SDK 종료 플래그만으로 덮어쓰는지 검사한다. |
| `StartClose`, `Lock`, `Spawn` | `Client::close`의 첫 실행에서 공유 플래그를 설정한다. `finish_close`는 뮤텍스를 잡고 H3 정리 작업의 핸들을 보관한다. |
| `CancelWaiter`, `FinishTask`, `LoseRuntime`, `Join`, `ReturnClose` | 대기 취소는 잠금만 놓는다. 작업 성공은 `Complete`, 작업 취소를 확인한 경우는 `Pending`으로 돌아간다. 작업의 생존 개수와 완료 확인을 별도로 기록한다. |

## 검증

`Signed`를 만든 뒤에도 `execute`는 매 발신 때 `dispatch`를 거칩니다.
발신을 허가한 뒤 `transport.rs`의 `Transport::send`가 호출 기한을 적용하고 두 전송 방식이 `Outgoing::into_message`로 요청을 조립합니다.
종료 플래그를 확인한 시점과 실제 전송 사이에는 여전히 종료가 끼어들 수 있습니다.
발신 허가 전 기한 만료와 잠금 대기 중 기한 만료는 [인증 갱신 모델](../ClientEpochRefresh/COVERAGE.md)에서 검사합니다.
정리 작업의 소유권과 대기 취소 조건은 유지됩니다.

기본 H3 설정은 생성 20,794개, 고유 5,916개, 깊이 23이었다. `Http1.cfg`는 생성 311개, 고유 133개, 깊이 11이었다. 둘 다 큐 0개와 종료 0을 확인했다.

`FiniteClose.cfg`는 H3와 같은 5,916개 고유 상태에서 `CloseSettles`도 검사했다.
두 클론이 각각 한 번 종료를 시도하고, 대기 취소는 각 한 번, 런타임 유실은 전체 한 번까지다.
진행 가능한 전이를 무한정 미루지 않는 `WF_vars(Advance)`를 가정한다.
이때 모든 종료 대기자가 취소 또는 반환되고, 실행 중인 정리 작업과 잠금 소유자가 남지 않는다.
반환한 대기자가 있으면 정리 작업의 정상 종료도 확인했다.
모든 대기자가 취소됐다면 작업 결과를 수거할 대기자가 없을 수 있다.
임시 사본에서 약한 공정성을 제거하면 무한 정지 경로가 생겨 종료 13으로 실패했다.

| 변형 | 종료 12로 확인한 위반 |
|---|---|
| `SkipDispatchCheck` | 서명 후 종료됐는데도 허가해 `NoNewAdmission` 위반 |
| `OverwriteResult` | 진행 중인 HTTP/1.1 결과를 바꿔 `PreserveDispatchedResult` 위반 |
| `DetachCleanup` | 대기자가 사라진 뒤 기존 작업이 남아 있는데 다른 클론이 새 작업을 생성해 `OneCleanupTask` 위반 |
| `CancelledAsComplete` | 작업 취소를 완료로 처리해 `CompleteRequiresJoin` 위반 |
| `ReopenOnDrop` | 종료 대기 취소로 새 작업을 허용해 `ClosedStaysClosed` 위반 |

`close_after_signing_refuses_dispatch_on_a_clone`은 한 클론의 서명 후 다른 클론을 종료하고 실제 전송 요청이 0건인지 확인한다.
`client/tests/closed.rs`는 이미 발신한 HTTP/1.1 요청, 종료 대기자 취소와 런타임 교체를 검사한다.
정리 태스크 패닉, QUIC 종료 패킷의 도달, 모든 응답의 성공, 실제 런타임에서 정리 작업이 반드시 끝난다는 보장은 제외한다.

```sh
TLC_WORKERS=2 bash scripts/ci/verify-tools.sh formal
cargo test --locked -p iris-client-rs --lib -- client::tests::closed:: close_after_signing_refuses_dispatch_on_a_clone
```

동기화 커밋: 1c2562ac29df69f02bbb81528a8e75db4c14cfbd. 이 커밋의 구현과 회귀 테스트를 현재 검증 파일의 기준으로 삼았습니다. `seal.sha256`에서 구현과 검증 파일의 일치 여부를 확인합니다.

Tokio 1.55.1과 `iris-shared-h3` 0.4.1에서 H3는 종료를 먼저 알리고 캐시된 연결과 전용 엔드포인트를 닫습니다.
0.4.0은 연결 차례와 연결 완료를 기다릴 때마다 종료 표식을 먼저 확인합니다. 0.3.5에서는 둘이 함께 준비되면 확인 순서가 정해져 있지 않았습니다. 연결이 끝난 뒤 캐시에 넣기 전에 종료를 다시 확인하는 절차는 같습니다.
0.4.0은 본문을 보내다 취소한 요청의 스트림을 재설정하고, 0.4.1은 헤더를 보내다 취소한 요청도 재설정합니다. 종료 표식을 확인하는 순서는 0.4.0과 같습니다. 이 모델은 전송 결과의 성공과 실패를 정하지 않으므로 전이는 바뀌지 않습니다.
SDK의 마지막 발신 허가와 실제 전송은 별개이며, 대기자 취소만으로 정리 작업의 소유권이 바뀌지 않습니다.
인증 갱신·종료 상태와 네트워크 전송 전 확인의 순서와 모델의 가정은 유지됩니다.
이 모델은 내부 런타임에서 연쇄적으로 발생한 패닉을 다루지 않습니다.

`client.rs`의 `ClientBuilder`는 토큰을 `Zeroizing<String>`으로 보관해 해제할 때 메모리에서 지웁니다. 서명, 인증 갱신, 재발급과 종료의 순서와 조건은 바뀌지 않아 모델과 증명을 고치지 않았습니다.
