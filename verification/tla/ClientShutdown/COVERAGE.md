# 클라이언트 종료와 발신 허가

종료 이후에 새 작업을 허가하거나, 기다리던 호출자가 사라졌다는 이유로 정리 작업을 중복 실행하면 클론들이 서로 다른 종료 결과를 보게 된다. 이미 발신한 결과를 미발송으로 바꾸면 잘못 재시도할 수 있다.

## 모델과 구현

클론 두 개가 각각 요청 한 번과 종료 한 번을 수행한다. H3에서는 정리 작업을 실행하는 런타임이 한 번 중단될 수 있다. HTTP/1.1 설정은 정리 작업을 생성하지 않는다.

| 전이 | 대응하는 `iris-client/src/` 코드 |
|---|---|
| `Check` | `client.rs`의 `Inner::check_open`, `client/epoch.rs`에서 로딩 잠금 뒤, `client/exchange.rs`의 `dispatch` 직전 검사다. `client/send.rs` 등 각 진입점의 반복 검사를 첫 단계로 묶는다. |
| `Dispatch`, `Return` | 마지막 허가와 실제 호출, 반환을 분리한다. 허가 이후 종료가 끼어들 수 있다. 실제 전송 결과가 실패일 수도 있다. `PreserveDispatchedResult`는 관측된 결과를 SDK 종료 플래그만으로 덮어쓰는지 검사한다. |
| `StartClose`, `Lock`, `Spawn` | `Client::close`의 첫 실행에서 공유 플래그를 설정한다. `finish_close`는 뮤텍스를 잡고 H3 정리 작업의 핸들을 보관한다. |
| `CancelWaiter`, `FinishTask`, `LoseRuntime`, `Join`, `ReturnClose` | 대기 취소는 잠금만 놓는다. 작업 성공은 `Complete`, 작업 취소를 확인한 경우는 `Pending`으로 돌아간다. 작업의 생존 개수와 완료 확인을 별도로 기록한다. |

## 검증

기본 H3 설정은 생성 20,794개, 고유 5,916개, 깊이 23이었다. `Http1.cfg`는 생성 311개, 고유 133개, 깊이 11이었다. 둘 다 큐 0개와 종료 0을 확인했다.

| 변형 | 종료 12로 확인한 위반 |
|---|---|
| `SkipDispatchCheck` | 서명 후 종료됐는데도 허가해 `NoNewAdmission` 위반 |
| `OverwriteResult` | 진행 중인 HTTP/1.1 결과를 바꿔 `PreserveDispatchedResult` 위반 |
| `DetachCleanup` | 대기자가 사라진 뒤 기존 작업이 남아 있는데 다른 클론이 새 작업을 생성해 `OneCleanupTask` 위반 |
| `CancelledAsComplete` | 작업 취소를 완료로 처리해 `CompleteRequiresJoin` 위반 |
| `ReopenOnDrop` | 종료 대기 취소로 새 작업을 허용해 `ClosedStaysClosed` 위반 |

`close_after_signing_refuses_dispatch_on_a_clone`은 한 클론의 서명 후 다른 클론을 종료하고 실제 전송 요청이 0건인지 확인한다. `client/tests/closed.rs`는 이미 발신한 HTTP/1.1 요청, 종료 대기자 취소와 런타임 교체를 검사한다. 정리 태스크 패닉, QUIC 종료 패킷의 도달, 모든 응답의 성공, 종료 작업이 반드시 끝난다는 진행성은 제외한다.

```sh
TLC_WORKERS=2 bash scripts/ci/verify-tools.sh formal
cargo test --locked -p iris-client-rs --lib -- client::tests::closed:: close_after_signing_refuses_dispatch_on_a_clone
```

동기화 커밋: 73e6391750d666a86550fceea32f4d3ac741e4f8. 구현과 함께 이 변경에서 추가한 대조 시험도 검토했다. `seal.sha256`에 기록했다.
