# 배포 런북

컨테이너와 단일 레플리카 Kubernetes 운영. 계약은 [ARCHITECTURE.md](../ARCHITECTURE.md), 서버 설정 키는 [crates/server/DESIGN.md](../crates/server/DESIGN.md).

## 시크릿

DSN과 토큰은 이미지·ConfigMap에 넣지 않는다. 환경 변수 또는 Kubernetes Secret으로만 주입한다.

| 값 | 주입 |
|----|------|
| 타깃 DSN | config `url_env`가 가리키는 env. 예: `OVERGRAPH_DW_URL` |
| query 토큰 | `OVERGRAPH_QUERY_TOKENS` 또는 `OVERGRAPH_QUERY_TOKENS_FILE` |
| admin 토큰 | `OVERGRAPH_ADMIN_TOKENS` 또는 `OVERGRAPH_ADMIN_TOKENS_FILE` |
| Bolt/HTTP TLS | PEM 파일 경로 `OVERGRAPH_BOLT_TLS_CERT`/`_KEY`, `OVERGRAPH_HTTP_TLS_CERT`/`_KEY` |

비루프백 listen은 query 토큰과 Bolt TLS가 필수다. 평문 `bolt://`는 루프백 개발만.

## 볼륨

- 카탈로그 SQLite와 인덱스 루트는 같은 호스트 로컬 디스크. NFS/RWX에 WAL·`flock`을 두지 않는다.
- PVC AccessMode는 `ReadWriteOnce`. `ReadWriteOncePod`는 같은 노드 인덱서 Job을 막으므로 쓰지 않는다.
- 서버는 카탈로그를 rw로 연다. 인덱서는 `open_read_only`.
- 서버 Deployment는 `strategy.type: Recreate`. 기본 RollingUpdate는 RWO Multi-Attach 교착이 난다.

## 용량

`pool_max` × 서버 레플리카(기본 1) ≤ 타깃 `max_connections`.

## 기동 순서

1. 카탈로그·인덱스 볼륨을 붙인 서버를 띄운다.
2. 관리 HTTP로 매핑을 등록한다. 비루프백이면 admin Bearer.
3. ETL로 타깃 테이블을 맞춘 뒤 인덱서를 실행한다. 인덱서 Job은 서버와 같은 hostname `podAffinity`다.
4. `/readyz`가 200이면 Bolt advertise 주소 또는 HTTP 질의 포트로 질의한다.

Bolt advertise는 클라이언트가 재접속할 `host:port`다. 클러스터 안에서는 Bolt Service DNS를 넣는다. bind `0.0.0.0`을 ROUTE에 넣지 않는다.

## Probe와 metrics

- startup: `GET /health` (ops 포트). 큰 세대 로드가 끝날 때까지 liveness를 미룬다
- liveness: `GET /health` (ops 포트). `timeoutSeconds`는 1초보다 여유 있게 둔다
- readiness: `GET /readyz` (ops 포트). 카탈로그·default target 풀·`current` 세대. 종료 중이면 실패. 같은 `current`면 세대를 다시 로드하지 않는다
- `/metrics`는 클러스터 내부만. Ingress에 올리지 않는다
- 관리 HTTP가 Ingress로 공개되면 `OVERGRAPH_OPS_LISTEN`으로 probe/metrics를 분리한다

## 백업

서버를 멈추지 않고:

```bash
sqlite3 /var/lib/overgraph/catalog/catalog.db "VACUUM INTO '/var/lib/overgraph/catalog/catalog.backup.db'"
```

인덱스 루트는 `current`와 세대 디렉터리를 함께 복사한다.

## Rollback

```bash
overgraph-indexer list-generations --index-root /var/lib/overgraph/index --target dw
overgraph-indexer rollback --index-root /var/lib/overgraph/index --target dw --generation <id>
```

진행 중 질의는 pin된 세대를 끝까지 본다. 새 질의는 rollback된 `current`를 본다.

## 컨테이너 quickstart

```bash
docker build -t overgraph:local .
docker run --rm -p 7687:7687 -p 8080:8080 -p 8081:8081 -p 9090:9090 \
  -e OVERGRAPH_DW_URL=postgres://... \
  -e OVERGRAPH_QUERY_TOKENS=query-token \
  -e OVERGRAPH_ADMIN_TOKENS=admin-token \
  -v overgraph-data:/var/lib/overgraph \
  overgraph:local --config /etc/overgraph/config.toml
```

이미지는 non-root `overgraph`(uid 10001)다. 설정·인증서·데이터 볼륨은 런타임에 붙인다. TLS 인증서는 Secret `overgraph-tls`(`tls.crt`/`tls.key`)로 붙인다.

```bash
kubectl apply -k deploy/k8s/base
```

베이스 `secret.yaml`은 placeholder다. 실제 DSN·토큰은 적용 전에 Secret으로 덮어쓴다. TLS Secret `overgraph-tls`(`tls.crt`/`tls.key`)도 따로 만든다.

## loom 네임스페이스

타깃은 loom `puppy-postgres`의 `dart` 스키마다. placeholder Secret과 인덱서 Job은 오버레이에 넣지 않는다.

1. Secret `overgraph-secrets`(`OVERGRAPH_DART_URL`, query/admin 토큰)와 `overgraph-tls`를 만든다.
2. `kubectl apply -k deploy/k8s/overlays/loom`
3. 관리 HTTPS `/api/meta`에 `crates/server/examples/dart/mapping.json`을 table→view→node|edge 순으로 등록한다.
4. `kubectl apply -f deploy/k8s/overlays/loom/indexer-job.yaml`
5. 인덱서 Job이 성공하고 `/readyz`가 200이면 Bolt 또는 HTTP 질의 포트로 질의한다.
