# oxid

High-performance URL shortener written in Rust. Live at **[oxid.uk](https://oxid.uk)**.

> 🇧🇷 [Leia em português](README-ptbr.md)

The shortener is not the point — **learning Rust and system design under real load
is**. The project is modelled on a case study that reached ~12,700 req/s
(100 million URLs per day) with read p95 in single-digit milliseconds.

## Design targets

| Requirement | Number |
|---|---|
| URLs created per day | 100 million (~1,157 writes/s) |
| Reads | ~11,574/s (1:10 write-to-read ratio) |
| Shortcode length | 7 Base62 characters (62⁷ ≈ 3.5 trillion) |
| Retention | 10 years (~365 billion rows) |
| Read latency | p95 < 50 ms |
| Errors under 2–3× peak | zero |

## How a shortcode is made

```
bigserial id  →  obfuscate  →  Base62 encode  →  zero-pad to 7  →  eDrBKMi
```

The database id goes through a **bijection** — modular multiplication by a prime
coprime with 62⁷ — so consecutive ids land far apart and the sequence is not
guessable from the code. Being a bijection, collisions are impossible by
construction: there is no retry loop and no uniqueness check on the code itself.

Resolution is the same path backwards, ending in a primary-key lookup.

Two properties are worth knowing:

- **Idempotent.** The same long URL always returns the same code, guaranteed by a
  unique constraint in Postgres — not by the application. Concurrent requests for
  the same URL cannot produce two codes.
- **Immutable.** A code never changes meaning, which is why the cache needs no
  invalidation and carries no TTL.

## Stack

| Layer | Choice |
|---|---|
| HTTP | [Axum](https://github.com/tokio-rs/axum) on Tokio |
| Database | PostgreSQL 18 via [sqlx](https://github.com/launchbadge/sqlx) (compile-time checked queries) |
| Cache | Redis, cache-aside with `allkeys-lru`, plus a negative cache |
| Rate limiting | [`tower_governor`](https://github.com/benwis/tower-governor) everywhere it costs something, never on the redirect |
| Front end | [Leptos](https://leptos.dev) CSR compiled to WebAssembly, served by nginx |
| Config | YAML layers via [`config`](https://github.com/rust-cli/config-rs) + [`secrecy`](https://github.com/iqlusioninc/crates) |
| Production | k3s on arm64, GitHub Actions, Traefik in front |
| Observability | `tracing` + Prometheus *(stage 7)* |
| Load testing | k6 *(stage 9)* |

The redirect is deliberately unlimited: it is the path the cache absorbs and
the one stages 9–10 push to 11k req/s. Limiting it would punish exactly the
traffic the system exists to serve.

## Layout

```
crates/
  oxid-api/       back end: routes, codec, repository, cache, config
  oxid-shared/    API contract — types shared by both sides
  oxid-web/       front end (Leptos, wasm32) + subset fonts
configuration/    base.yaml → <environment>.yaml → APP_* env vars
migrations/       sqlx migrations
infra/            Dockerfiles, compose, nginx, k8s manifests
.github/          CI (when a PR is ready) and deploy (main only)
```

`oxid-shared` is where full-stack Rust pays off: request and response types live
in one place, so **changing a field in the back end breaks the front end at
compile time**. The contract is enforced by the compiler, not by an integration
test.

> The decision log lives in `docs/DECISOES.md` (Portuguese) and is **not in this
> repository** — `docs/` is ignored globally on the author's machine. Every
> decision below is summarised here or in `ROADMAP.md`.

## Front end

One page: paste a URL, get a code. While you type, a meter shows the length
you are at collapsing onto the seven characters it will become.

Links you create are kept in **`localStorage`**, so closing the tab does not lose
them. Not a cookie: a cookie for the origin would ride along on every `/{code}`
redirect, adding bytes to the one path the whole system is tuned around. The list
never touches the network — which also means it does not follow you to another
browser or device, and clearing site data clears it.

Removing a link from the list does **not** disable it. Codes are immutable and
shared: the same long URL yields the same code for everyone, so "deleting" one
would be deleting someone else's link. It is also why the redirect can be a 301.

The typeface is JetBrains Mono, self-hosted and subset to ASCII plus ten symbols
— 5 KB per weight, against ~90 KB for the full family.

## Running it

Requires Docker. Everything else lives inside the containers.

```bash
cp .env.example .env

docker compose --env-file .env \
  -f infra/docker-compose.yml \
  -f infra/docker-compose.local.yml up
```

| Service | URL |
|---|---|
| API | http://127.0.0.1:3000 |
| Front end | http://127.0.0.1:8080 |
| Postgres | `localhost:5432` |
| Redis | `localhost:6379` |

Both services hot reload from the host: the source is bind-mounted, `watchexec`
restarts the API and `trunk` rebuilds the front end. `Ctrl+C` tears everything
down in well under a second.

### Without Docker

Postgres and Redis still come from compose; the rest runs natively.

```bash
docker compose --env-file .env -f infra/docker-compose.yml up -d
cargo sqlx migrate run

cargo run -p oxid-api                      # API
cd crates/oxid-web && trunk serve          # front end
```

## API

### `POST /v1/shorten`

```bash
curl -X POST http://127.0.0.1:3000/v1/shorten \
  -H 'Content-Type: application/json' \
  -d '{"url":"https://example.com/a/very/long/path"}'
```

```json
{
  "code": "eDrBKMi",
  "short_url": "http://127.0.0.1:3000/eDrBKMi",
  "long_url": "https://example.com/a/very/long/path",
  "owned": false
}
```

Only `http` and `https` are accepted. `javascript:` and `data:` URLs parse fine
but would turn the shortener into an XSS vector on a trusted domain, so the
scheme is checked explicitly.

### `GET /{code}`

Answers **301** with the original URL in `Location`. The redirect sits at the
root on purpose: `/v1/urls/` would spend nine characters on a URL whose entire
job is being short.

A malformed code answers 404 rather than 400 — separating the two would leak the
shortcode format to anyone probing the endpoint.

### `GET /health`

### Errors

Errors follow [RFC 9457](https://www.rfc-editor.org/rfc/rfc9457), served as
`application/problem+json`:

```json
{
  "type": "/problems/invalid-url",
  "title": "Invalid URL",
  "status": 400,
  "detail": "only http and https urls are accepted"
}
```

`title` is stable and safe for clients to match on; `detail` describes the single
occurrence. Database errors never reach the client — table, column and constraint
names would hand out a map of the schema.

## Custom domains

An account can put a chosen name on a domain it owns, such as
`https://go.example.com/launch`. Generated codes stay on the service's own domain,
and the two never mix: a custom domain does not serve generated codes, and the
main domain does not serve names.

The requests for those names have to reach this service with the original `Host`
header. The calls below take an API token, created on the account screen, or the
session cookie.

Connect the domain (up to 5 per account). `reserved_names` is optional and lists
up to 100 paths the domain's own site already answers. Connecting the same domain
again replaces the list, or keeps it when none is sent:

```bash
curl -X POST http://127.0.0.1:3000/v1/domains \
  -H "Authorization: Bearer $OXID_TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"host":"go.example.com","reserved_names":["blog"]}'
```

```json
{
  "host": "go.example.com",
  "reserved_names": ["blog"],
  "txt_name": "_oxid.go.example.com",
  "txt_value": "oxid-verify=<token>"
}
```

Publish that TXT record at your DNS provider, then ask for the check. Until the
record is visible the answer is still `200`, without `verified_at`:

```bash
curl -X POST http://127.0.0.1:3000/v1/domains/go.example.com/verify \
  -H "Authorization: Bearer $OXID_TOKEN"
```

Then point the domain at the service with a CNAME record. With the `APP_EDGE__*`
variables set, the same call also registers the domain on Cloudflare (custom
hostnames), which issues its certificate, and the answers carry `live`: `false` until
the record is seen and the certificate is out, `true` once the domain opens. Repeat the
call to check again. Without those variables `live` is absent, and the certificate and
the route are up to whoever runs the service.

| Variable | What it is |
|---|---|
| `APP_EDGE__API_TOKEN` | Cloudflare token with "SSL and Certificates: Edit" on the zone |
| `APP_EDGE__ZONE_ID` | the zone with Cloudflare for SaaS enabled |
| `APP_EDGE__ORIGIN` | proxied host in that zone that reaches this service, such as `customers.example.com` |

Set `APP_APPLICATION__DOMAINS_ACCOUNT` to an account id to keep custom domains to that
account: the others do not see the menu item, and connecting a domain answers `400`.

Accounts whose domain is on Cloudflare can skip creating records by hand:
`GET /v1/domains/{host}/setup` answers with `url`, a signed
[Domain Connect](https://www.domainconnect.org) link where Cloudflare creates both once the
owner approves. It takes the two `APP_DOMAIN_CONNECT__*` variables and a template accepted by
Cloudflare, both explained in [`infra/domain-connect`](infra/domain-connect/README.md).
Without them, for other providers and for a domain without a subdomain, `url` is absent.

The service holds up to 100 domains, which is what the plan includes, and up to 5
addresses of the same registered domain, counting every account. Past either limit, a new
one takes the place of the oldest address registered a week ago or more that never pointed
here. With none to replace, the check answers `409` for the limit per
domain and `503` for the total. The owner of a replaced address keeps the proof, and another
check registers it again when there is room.

A domain follows its TXT record. If it changes hands, the new owner's check moves
it to their account once the previous record is gone, and the names of the previous
account stop working within a minute.

Create a link. A name has up to 40 characters: lowercase letters, digits and
hyphens between them. Send `domain` as the API returned it:

```bash
curl -X POST http://127.0.0.1:3000/v1/shorten \
  -H "Authorization: Bearer $OXID_TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"url":"https://example.com/page","domain":"go.example.com","alias":"launch"}'
```

```json
{
  "code": "eDrBKMi",
  "short_url": "https://go.example.com/launch",
  "long_url": "https://example.com/page",
  "owned": true
}
```

`code` is what `PATCH /v1/urls/{code}` (body `{"url":"..."}`),
`DELETE /v1/urls/{code}` and `GET /v1/urls/{code}/stats` take. A name redirects
with `302`, because its destination can change.

| Call | Answers |
|---|---|
| `POST /v1/domains` | `200`; `400` invalid domain or reserved name, too many domains; `401` |
| `POST /v1/domains/{host}/verify` | `200`; `401`; `404`; `409` another account proved it and its record is still published; `503` the domain could not be registered on Cloudflare |
| `DELETE /v1/domains/{host}` | `204`; `401`; `404`; `409` it still has links |
| `POST /v1/shorten` with a name | `200`, same link if repeated; `400` only one of `domain` and `alias`, invalid name or URL; `401`; `404` domain not yours or not verified; `409` name taken or reserved (`v1` and `health` always are) |
| `PATCH /v1/urls/{code}` | `200`; `400`; `401`; `404` not a named link of yours, or its domain is no longer verified for your account |
| `DELETE /v1/urls/{code}` | `204`; `401`; `404` not a named link of yours |
| `GET https://<domain>/<name>` | `302`; `404`; `503` with `Retry-After` when the database is out |

Calls that write can also answer `429`.

## Observability

Metrics are served on **their own port**, never on the public router:

```bash
curl http://127.0.0.1:9090/metrics
```

That separation is deliberate. Traefik forwards everything that is not the front
end to this service, so a `/metrics` route would publish request volumes, latency
distributions and cache behaviour to the internet. In the cluster the port is
declared on the Deployment and left out of the Service.

Prometheus and Grafana are a separate compose file, so the everyday `up` stays
light:

```bash
docker compose --env-file .env \
  -f infra/docker-compose.yml \
  -f infra/docker-compose.local.yml \
  -f infra/docker-compose.observability.yml up
```

| Service | URL |
|---|---|
| Grafana (anonymous, admin) | http://127.0.0.1:3001 |
| Prometheus | http://127.0.0.1:9091 |

The dashboard is provisioned from `infra/grafana/provisioning/` — p50/p95/p99 per
route, requests per second by status, cache hit rate, lookups by outcome, and pool
connections. A dashboard clicked together in the UI would live only in Grafana's
volume and could never be reviewed in a pull request.

Three details worth knowing:

- **The route label comes from the matched path**, not the URL. On `/{code}` those
  differ on every request, and labelling with the real path would create one time
  series per shortcode.
- **Latency buckets are chosen, not default.** Stage 10 targets p95 under 50 ms,
  so the resolution sits below 100 ms where the answers actually land.
- **Pool gauges are read at scrape time**, so they are never staler than the
  scrape. `total - idle` is the number that matters: pinned at `max_connections`
  means requests are queueing on the pool rather than on the database.

## Measured performance

Stage 9, against the live deployment on a **2 vCPU arm64 node it does not have to
itself** — the same box runs the database, the cache, the proxy, the monitoring
stack and unrelated projects. Scripts are in [`infra/k6`](infra/k6).

| | |
|---|---|
| Sustained, all thresholds green | **2,546 req/s** (2,315 reads + 231 writes) |
| Read p95, client side | **23.2 ms** — of which 19 ms is network round trip |
| Read p95, server side | **~4 ms** |
| Errors | **zero**, at every scale tested |
| Cache hit rate under load | **100%** — 5,613 hits/s, no misses |
| Writes, measured while seeding | **1,230/s** with zero failures |

Zero errors held even where latency did not: at 6,366 req/s the p95 degraded to
186 ms, but 1.2 million requests produced no 5xx and no refused connections. The
service queues rather than breaking.

**The bottleneck is CPU**, and the measurement rules out the usual suspects. The
connection pool sat fully idle throughout — at a 10:1 read ratio the reads never
reach the database. Every cache lookup was a hit. Pressure stall information on
the node showed all cluster tasks blocked waiting for CPU 17% of the time.

The knee is narrow: p95 jumps from 23 ms to 109 ms for 1.5x the load. That is a
queue crossing saturation, not gradual degradation — which is why stage 10 has to
add capacity rather than tune configuration. Full scale would need roughly 2,780
mCPU against the 2,000 the node has in total.

One method note that generalises: load was generated from outside the datacentre,
19 ms away. That turned out not to matter, because the gap between client and
server percentiles collapses exactly where queueing begins — 186.5 ms against
181.7 ms at saturation. Measuring from both sides is what makes the run
defensible, since server telemetry does not depend on the generator.

## Development

```bash
# tests (Postgres must be up — each test gets its own temporary database)
cargo test --workspace --exclude oxid-web

# lint: fmt, back end, and the front end on its wasm target
cargo fmt --all --check \
  && cargo clippy --workspace --exclude oxid-web --all-targets -- -D warnings \
  && cargo clippy -p oxid-web --target wasm32-unknown-unknown --all-targets -- -D warnings
```

Warnings are errors here. Clippy runs with `pedantic` denied, and `unwrap`,
`expect`, `panic`, indexing and unchecked arithmetic are all denied outside
tests — every panic has to be a deliberate, argued decision.

The front end needs its own clippy run: lints that only exist on `wasm32` stay
invisible from the host target. Both crates are library + binary rather than a
plain binary, because in a pure binary `unreachable_pub` and `redundant_pub_crate`
contradict each other.

### Changing queries

`sqlx` validates SQL against the real schema at compile time. After touching a
query or a migration:

```bash
cargo sqlx prepare
```

That refreshes `.sqlx/`, which is committed so CI builds without a database
(`SQLX_OFFLINE=true`).

## Deployment

Every push to `main` builds both images on a **native arm64 runner**, runs the
migrations as a Kubernetes `Job`, and rolls out API then front end **by digest**
— never by `latest`, which cannot tell you what is running nor what to roll back
to. A push to a pull request only checks the formatting: the full CI runs once,
when the pull request leaves draft, and has to pass before the merge.

`infra/k8s/` holds manifests you can adapt: namespace, Postgres, Redis, API,
front end, the migration `Job` and the RBAC the deploy uses. What is deliberately
**not** here is the glue to one particular environment — proxy routes, hostnames,
node measurements. Every deployment differs there, and a stranger's wiring is
noise rather than a starting point.

## Roadmap

| Stage | Status |
|---|---|
| 1. Async foundation | ✅ |
| 2. Base62 + obfuscating bijection | ✅ |
| 3. Persistence with sqlx | ✅ |
| 4. Write and read routes | ✅ |
| 5. Redis cache (cache-aside + negative cache) | ✅ |
| 5.1 Saved links in the browser | ✅ |
| 5.2 Lighthouse fixes | partly — contrast, ARIA and touch targets done |
| 6. Configuration and pool sizing | ✅ (pulled forward) |
| 7. Observability (Prometheus + Grafana) | ✅ |
| 8. Limits of a single node | ✅ |
| 9. Load testing with k6 | ✅ — ceiling measured, bottleneck named |
| 10. Optimization loop to full scale | |
| 11. Accounts and sessions | |
| 12. Click analytics | |

Details in [`ROADMAP.md`](ROADMAP.md).

## License

MIT
