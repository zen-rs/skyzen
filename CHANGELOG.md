# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.8.0](https://github.com/zen-rs/skyzen/compare/v0.7.0...v0.8.0) - 2026-12-09

### Other

- *(deps)* [**breaking**] update http-kit crates to 0.9.0 and zenwave to 0.14.0
- *(cli)* replace anyhow with thiserror CliError

## [0.7.0](https://github.com/zen-rs/skyzen/compare/v0.6.1...v0.7.0) - 2026-11-30

### Added

- *(runtime)* converge compio onto 0.20.0-beta.2 and use http-kit-io's receive ring
- *(storage,s3)* add conditional puts and S3StorageBuilder
- *(web)* add host/header route predicates, askama Template responder, and static multi-range / If-Range
- *(proxy)* add load balancing, health checks, timeouts, and retries
- *(auth)* add wasm32 JWT, JWKS/OIDC, Basic/ApiKey extractors, and OpenAPI security schemes
- *(middleware)* add br/zstd and streaming compression, wasm32 Timeout, sliding-window rate limits, and ConcurrencyLimit
- harden WebSocket, Multipart, and StaticDir defaults
- enable native HTTP/2 on outbound proxy, AWS, and Azure clients
- add native owned-buffer HTTP/2 server and RFC 8441 WebSockets
- *(durable)* [**breaking**] keep a Durable Object resident while a guard is held
- [**breaking**] hand each serving thread's context to the endpoint factory
- *(runtime)* serve cached static files from the ring's registered region
- *(cli)* run the native service unprivileged, with its variables in an EnvironmentFile
- *(manifest)* [native.server] for a native deployment's address and busy polling
- *(cli)* apply [native.linux] with `skyzen deploy --provider native`
- *(core)* list each interface's receive-queue interrupts for placement
- *(manifest)* add the [native.linux] host acceleration section
- *(runtime)* busy polling as an operator setting
- *(core)* share the io_uring NAPI registration with skyzen doctor
- *(cli)* report the zero-copy locked-memory limit in skyzen doctor
- *(runtime)* [**breaking**] serve on http-kit 0.8 and zenwave 0.12 with operator io_uring settings
- *(cli)* report Linux acceleration in skyzen doctor
- *(proxy)* splice bodies and upgraded tunnels
- *(core)* [**breaking**] build Upgraded from a connection's halves, spliceable on Linux

### Fixed

- *(openapi)* register element schemas instead of bare Vec components
- *(runtime)* satisfy clippy 1.100 on the native server without its features
- *(runtime)* satisfy clippy on the Linux-only region code
- *(runtime)* bind HTTP/3 and TCP on a port both can take
- *(aws)* carry the SDK's timeouts on each request
- *(cli)* import Context for every Linux-only helper of the native deploy
- *(runtime)* convert the ring flag without a truncating cast
- *(cli)* build the native deploy only for Linux
- *(deps)* take http-kit-io 0.6.2, which reports a file round's partial progress
- *(runtime)* keep the Windows build free of unix-only imports and lints
- *(proxy)* dial upstreams with the serving thread's driver
- *(runtime)* box the TLS handshake future the connection task awaits

### Other

- *(runtime)* dial concurrent clients in multi-thread spread assertions
- *(static_files)* build ServingThread inside the compio test runtime
- *(runtime)* serve on single-issuer rings with deferred task work
- Merge remote-tracking branch 'origin/main' into perf/173-hotpath
- Merge remote-tracking branch 'origin/main' into feat/256-web-routing-templates
- Merge remote-tracking branch 'origin/main' into feat/254-auth-wasm-jwks
- Merge remote-tracking branch 'origin/main' into feat/255-middleware
- Merge remote-tracking branch 'origin/main' into feat/255-middleware
- sync deployment guide, proxy resilience docs, and embed_hyper.rs comments
- keep PR markdown-only by dropping embed_hyper.rs comment tweak
- Merge remote-tracking branch 'origin/main' into docs/update-readme
- Merge remote-tracking branch 'origin/main' into feat/255-middleware
- Merge branch 'main' into perf/173-hotpath
- Merge remote-tracking branch 'origin/main' into docs/update-readme
- Merge branch 'main' into feat/256-web-routing-templates
- Merge remote-tracking branch 'origin/main' into feat/258-proxy-lb-resilience
- add in-repo skyzen skill and require keeping it synced in AGENTS.md
- Merge remote-tracking branch 'origin/main' into feat/258-proxy-lb-resilience
- update READMEs for HTTP/2, HTTP/3, io_uring, proxy, embedding, and no_std
- trim per-request dispatch, extension, and log overhead on the hot path
- Merge remote-tracking branch 'origin/main' into perf/261-hotpath
- Merge remote-tracking branch 'origin/main' into feat/258-proxy-lb-resilience
- Merge branch 'main' into feat/254-auth-wasm-jwks
- Merge remote-tracking branch 'origin/main' into feat/108-harden-defaults
- perf!(core, routing, runtime): cut per-request allocations, cross-core atomics, and body copies
- Merge remote-tracking branch 'origin/main' into fix/26-openapi-vec-schema
- add cargo-deny supply-chain check
- Drop the `get` route-builder alias
- Drop unused_dependencies from scaffold templates and keep the example at warn
- Leave cargo::unused_dependencies at warn: several member deps serve feature/platform-intersection domains Cargo cannot express
- replace the cargo-machete job with cargo::unused_dependencies
- *(static-files)* write the region test's files before the router watches the directory
- *(cli)* take map_or_default for the NIC interrupt lookup
- take map_or_default where clippy 1.100 asks for it in azure and test
- take map_or_default where clippy 1.100 asks for it
- Merge remote-tracking branch 'origin/main' into perf/163-ring-inc
- Merge remote-tracking branch 'origin/main' into feat/229-deploy
- *(deps)* take zenwave and executor-core from git, drop the patch section
- *(runtime)* register the receive ring for incremental consumption
- document [native.server] and the native service's sandbox
- *(core)* share the native server's variable names with the CLI
- document [native.linux] and the native deployment
- *(static-files)* print the server's record when a region arrives changed
- *(proxy)* name IoSettings without a link the rt-less build cannot resolve
- *(proxy)* box the kernel TLS tests' server handshake
- *(runtime)* box the handshake inside negotiate rather than at each caller
- *(runtime)* document why the handshake future is boxed on negotiate itself
- *(proxy)* adopt the kernel TLS tests' sockets through a Compio value
- *(proxy)* pass the consuming writer's pipe offer through
- *(core)* read the steering placement in skyzen-core
- fix rustls dependency spacing

### Changed

- *(perf)* trim per-request overhead on the dispatch hot path ([#173](https://github.com/zen-rs/skyzen/issues/173)):
  - the `request completed` log line is demoted from `INFO` to `DEBUG` in the h1, h2, Hyper, HTTP/3 and Lambda adapters, and neither the request path nor the method is copied per request. Applications that want INFO-level request logs should attach the `Trace` middleware (`Route::layer(Trace::new())`).
  - `Params` + `MatchedPath` now travel in a single `RouteMatch` extension insert per matched route — with the route parameters stored inline (no heap allocation for ordinary names and values) — and the router no longer inserts the default `RequestBodyLimit`: extractors treat absence as the default.
  - a `Router` clone is a single `Rc` bump, so per-request dispatch clones one refcount instead of several.

## [0.6.1](https://github.com/zen-rs/skyzen/compare/v0.6.0...v0.6.1) - 2026-11-11

### Added

- *(runtime)* steer each connection to the thread on the CPU that received it

### Fixed

- make connection steering pass clippy on Linux

### Other

- Merge remote-tracking branch 'origin/main' into feat/227-steering
- build the skyzen CLI before uploading it
- Merge remote-tracking branch 'origin/main' into ci/219-cli-artifacts
- Merge remote-tracking branch 'origin/main' into ci/222-cargo-dist-0.34
- Merge remote-tracking branch 'origin/main' into ci/219-cli-artifacts
- build binaries with cargo-dist 0.34
- release from main and retire dev
- upload the skyzen CLI each native test job builds

## [0.6.0](https://github.com/zen-rs/skyzen/compare/v0.5.2...v0.6.0) - 2026-11-11

### Added

- *(azure)* pool a client's connections on the thread that uses it
- *(aws)* pool an SDK client's connections on the thread that uses it
- *(test)* record the thread each connection is dialed on
- *(proxy)* tunnel protocol upgrades to the upstream
- *(aws)* restore the credential_process credentials source without tokio
- *(test)* add LoopbackServer for end-to-end backend tests
- *(proxy)* reverse-proxy endpoint
- *(routing)* mount any endpoint under a prefix
- *(runtime)* serve HTTP/3 on quiche beside the TLS listener
- *(h1)* advertise an alternative service on every response
- *(cli)* precompress static files in skyzen build
- *(static-files)* cached file regions, precompressed variants
- *(runtime)* terminate TLS with http-kit-tls over owned-buffer streams
- *(runtime)* [**breaking**] serve unix sockets through http-kit-io, hyper included
- [**breaking**] #[skyzen::main] serves one compio runtime per core over skyzen-h1
- *(h1)* serve any acceptor, with an optional connection limit
- *(hyper)* [**breaking**] serve h1, h2 and upgrades on every http-kit-io driver, compio included
- [**breaking**] Server over http-kit-io listeners with per-thread !Send routers
- [**breaking**] bound on SendEndpoint where an endpoint's future crosses threads
- [**breaking**] adapt to http-kit's frame-based Body
- *(middleware)* RateLimit — fixed-window counter over portable KV ([#169](https://github.com/zen-rs/skyzen/pull/169))
- *(middleware)* sessions on KV, the cookie itself, or process memory ([#170](https://github.com/zen-rs/skyzen/pull/170))
- *(middleware)* SecurityHeaders — the standard hardening headers ([#167](https://github.com/zen-rs/skyzen/pull/167))
- *(web)* conditional requests — Conditional<R>, Preconditions, AutoETag ([#166](https://github.com/zen-rs/skyzen/pull/166))
- *(extract)* Valid<E> — garde validation on decoded payloads ([#165](https://github.com/zen-rs/skyzen/pull/165))
- *(middleware)* RequestId, Trace and MatchedPath ([#162](https://github.com/zen-rs/skyzen/pull/162))
- *(middleware)* Csrf — origin checks for cookie-authenticated writes ([#168](https://github.com/zen-rs/skyzen/pull/168))
- *(cookies)* signed and private jars behind CookieKeys ([#163](https://github.com/zen-rs/skyzen/pull/163))
- *(runtime)* terminate TLS in the native server ([#144](https://github.com/zen-rs/skyzen/pull/144))
- request body decompression middleware

### Fixed

- *(aws)* [**breaking**] fetch credentials on the coordinating thread's pools
- *(runtime)* [**breaking**] build HTTP service clients on each serving thread
- *(aws)* report a transport that cannot be built as a connector error
- *(aws)* hand the SDK's connect and read timeouts to zenwave
- *(aws)* honor the SDK's connect and read timeouts on the zenwave client
- *(azure)* take an error status from zenwave 0.10 as the response it is
- *(runtime)* lint clean with default features
- *(runtime)* refuse http3 beside OpenSSL-backed native-tls and box a large test join
- *(azure)* [**breaking**] run blob, Service Bus, Storage queue and SQL without a tokio runtime
- *(s3)* do the S3 client's I/O on zenwave's native backend
- *(aws)* [**breaking**] do the AWS SDK's I/O on zenwave's native backend
- *(redis)* [**breaking**] run the connection on redis's smol runtime
- *(services)* [**breaking**] run sqlx on its runtime-neutral smol runtime
- *(runtime)* treat a request without its QUIC connection info as a broken contract
- *(runtime)* serve accepted TCP connections with TCP_NODELAY
- *(static-files)* read files with std on Windows; gate Identity on static-files
- *(runtime)* stop shortening the TLS handshake deadline in tests
- *(runtime)* compile the per-thread TCP listener out on Windows
- *(runtime)* deal connections from one acceptor on Windows
- *(runtime)* one IOCP port for every serving thread on Windows
- *(runtime)* Socket::tcp lints clean where only TCP exists
- *(test)* build the native example in the test; match Socket without an irrefutable pattern
- *(release)* tag member crates <dir>/v<version>
- pass wasm32 clippy and run it in CI
- satisfy current clippy across the workspace
- *(extract)* [**breaking**] trust proxy headers only from configured proxies ([#160](https://github.com/zen-rs/skyzen/pull/160))
- *(redis)* make rediss:// actually negotiate TLS ([#145](https://github.com/zen-rs/skyzen/pull/145))

### Other

- move zenwave to 0.10.1
- Merge remote-tracking branch 'origin/dev' into fix/185-runtime-neutral-services
- *(proxy)* read the Upgrade fields in one place
- *(proxy)* stream an HTTP/3 request through the proxy to an HTTP/1.1 origin
- *(redis)* make the compio handshake test assert what it claims
- *(proxy)* move to zenwave 0.10
- Merge remote-tracking branch 'origin/dev' into feat/184-reverse-proxy
- Merge remote-tracking branch 'origin/dev' into fix/185-runtime-neutral-services
- *(redis)* make the rediss handshake test deterministic
- give cargo-hack the feature selection per package
- keep the feature checks off the http3 and OpenSSL pair
- *(routing)* make the mount wrapper's constructor const
- *(agents)* record the reverse proxy's invariants
- Merge remote-tracking branch 'origin/dev' into feat/181-h3-server
- *(static-files)* share the cached file with each region through an Arc
- *(deps)* bump http-kit to 0.6, http-kit-io 0.4, http-kit-h1 0.3, http-kit-h3 0.3 and http-kit-tls 0.2
- *(cli)* build the expected precompress path with the platform separator
- static file cache and [static_files] precompress
- *(middleware)* read Accept-Encoding through one shared parser
- *(runtime)* box the TLS test joins that kernel TLS state makes large
- load the kernel TLS module before the Linux tests
- Merge pull request #201 from zen-rs/ci/198-cache-budget
- drop the duplicate clippy run and coverage debuginfo from the cache budget
- Merge pull request #197 from zen-rs/feat/179-thread-per-core
- *(hyper)* test against http-kit-h3 0.2
- give every compiling job its own cache key and keep caches under the repo budget
- Merge origin/dev into feat/179-thread-per-core
- Merge pull request #196 from zen-rs/feat/180-hyper-server
- Merge remote-tracking branch 'origin/dev' into feat/178-server-trait
- *(release)* tag skyzen-h1 as h1/v<version>
- per-thread routers, the upgrade handover and the new Server call
- Merge remote-tracking branch 'origin/dev' into chore/http-kit-31-body-frames
- run cargo audit directly instead of the audit-check reporter
- depend on http-kit 0.5 and zenwave 0.9
- *(azure)* dogfood zenwave for outbound HTTP ([#159](https://github.com/zen-rs/skyzen/pull/159))

## [0.5.2](https://github.com/zen-rs/skyzen/compare/v0.5.1...v0.5.2) - 2026-11-05

### Fixed

- reach database drivers, sqlx runtimes and TLS only through features

### Other

- let the minimal consumer use skyzen itself

## [0.5.1](https://github.com/zen-rs/skyzen/compare/v0.5.0...v0.5.1) - 2026-11-05

### Added

- *(services)* build the SQLite backend from a caller-supplied pool

### Fixed

- *(services)* queue SQLite writes on one connection

### Other

- *(services)* open the contention databases by options, not a path-derived URL
- Merge pull request #130 from zen-rs/ci/drop-typos
- drop the typos check
- drop x86_64-apple-darwin from dist release targets
- attest release artifacts with build provenance

## [0.5.0](https://github.com/zen-rs/skyzen/compare/v0.4.4...v0.5.0) - 2026-10-27

### Added

- *(durable)* [**breaking**] require every DurableObject to declare PERSIST
- *(runtime)* serve HTTP over unix sockets via --listen unix:
- *(wasm)* pass a fetched JS response body through untouched
- *(services)* expose native durable storage sync ([#103](https://github.com/zen-rs/skyzen/pull/103))
- [**breaking**] adopt sqlx 0.9 and stop forcing sqlx backends on leaf crates ([#99](https://github.com/zen-rs/skyzen/pull/99))
- *(cli)* add deploy --upload-only for wrangler versions upload ([#98](https://github.com/zen-rs/skyzen/pull/98))

### Fixed

- *(runtime)* mark the non-unix ListenAddr fallback const
- *(cloudflare)* render a rejected fetch's JS error message, not its JsValue Debug ([#100](https://github.com/zen-rs/skyzen/pull/100))
- *(cloudflare)* serve Content-Encoding bodies with encodeBody: manual ([#97](https://github.com/zen-rs/skyzen/pull/97))

### Other

- Merge pull request #122 from zen-rs/ci/version-only-skip
- skip the build and audit jobs on a version-only diff
- Merge main back into dev after 0.4.4
- ignore RUSTSEC-2026-0387 until the AWS SDK bumps crypto-bigint
- *(runtime)* do not warn when the unix socket is already unlinked
- dedupe push/PR runs and stop cache churn ([#101](https://github.com/zen-rs/skyzen/pull/101))

## [0.4.4](https://github.com/zen-rs/skyzen/compare/v0.4.3...v0.4.4) - 2026-09-27

### Fixed

- *(cloudflare)* share one wasm instance and replace it only when poisoned ([#93](https://github.com/zen-rs/skyzen/pull/93))

## [0.4.3](https://github.com/zen-rs/skyzen/compare/v0.4.2...v0.4.3) - 2026-09-27

### Fixed

- *(cloudflare)* never share a wasm instance between live invocations ([#88](https://github.com/zen-rs/skyzen/pull/88))

### Other

- merge main back into dev after the 0.4.2 release

## [0.4.2](https://github.com/zen-rs/skyzen/compare/v0.4.1...v0.4.2) - 2026-09-25

### Fixed

- *(scaffold)* pin the generated project's utoipa to skyzen's major line
- *(cloudflare)* recover the wasm instance after a hard abort
- *(cli)* ignore read events in the dev watcher

### Other

- track crate-ci/typos by its v1 tag

## [0.4.1](https://github.com/zen-rs/skyzen/compare/v0.4.0...v0.4.1) - 2026-09-18

### Fixed

- *(release)* version skyzen, its macros, the Cloudflare crates and the CLI together
- *(cli)* define the cargo-dist build profile

## [0.4.0](https://github.com/zen-rs/skyzen/compare/v0.3.0...v0.4.0) - 2026-09-18

### Added

- [**breaking**] keep a Durable Object's struct alive for the instance

### Fixed

- *(ci)* let the PR source gate admit release-plz pull requests
- *(release)* decide versions from commits alone, without cargo-semver-checks

### Other

- Merge pull request #65 from zen-rs/fix/release-without-semver-checks
- ship prebuilt skyzen-cli binaries via cargo-dist
- run tests with cargo nextest ([#59](https://github.com/zen-rs/skyzen/pull/59))
- publish to crates.io via OIDC trusted publishing ([#57](https://github.com/zen-rs/skyzen/pull/57))
- gate pull requests into main so only dev may merge ([#58](https://github.com/zen-rs/skyzen/pull/58))

## [0.3.0](https://github.com/zen-rs/skyzen/compare/v0.2.1...v0.3.0) - 2026-09-05

### Added

- *(openapi)* [**breaking**] serve Scalar as the default API docs UI

### Fixed

- *(cloudflare)* send queue messages as a Uint8Array view
- *(wasm)* omit bodies for null-body responses
- *(azure)* [**breaking**] speak the Service Bus REST API directly, dropping legacy azure_core

### Other

- Merge pull request #50 from zen-rs/feat/skyzen-openapi-command
- Merge pull request #48 from zen-rs/feat/openapi-on-wasm
- Merge pull request #38 from zen-rs/fix/issue-37-null-body-response
- Merge pull request #41 from zen-rs/feat/unified-secrets
- *(readme)* add GitHub Secrets and .env integration
- Revert "docs(readme): add GitHub Secrets and .env integration"
- *(readme)* add GitHub Secrets and .env integration

## [0.2.1](https://github.com/zen-rs/skyzen/compare/v0.2.0...v0.2.1) - 2026-08-29

### Added

- *(cli)* refuse committed secrets on CLI load
- *(manifest)* interpolate deploy-time environment placeholders

## [0.2.0](https://github.com/zen-rs/skyzen/compare/v0.1.2...v0.2.0) - 2026-08-27

### Added

- *(manifest)* let an rds-data wiring name the cluster it addresses
- *(manifest)* wire Azure SQL from a [native.database] declaration
- *(aws)* build an RdsDataDb from named parts
- [**breaking**] reach Azure SQL through a portable T-SQL DbBackend
- *(cli)* install, preflight and report every declarative backend
- *(macros)* wire every cloud backend from [native.*] declarations
- *(azure)* read a Storage queue's signed URL from a named variable
- *(manifest)* model native wiring as per-backend tagged variants
- *(cli)* give the api template a database and a migration to apply
- *(cli)* report D1 migration status instead of refusing to
- *(services)* portable SQL migrations, embedded and applied on every backend
- *(deploy)* serve AWS Lambda and Azure Functions from the same binary
- *(aws)* add an RDS Data API DbBackend for Aurora
- *(runtime)* [**breaking**] drive `#[skyzen::queue]` natively, not only on Cloudflare
- *(cli)* add d1 migrations and forward runner arguments from dev
- *(cli)* [**breaking**] rebuild the command surface, the wrangler renderer and the dev loop
- *(manifest)* [**breaking**] one typed Skyzen.toml schema for the CLI and the macros
- *(ws)* [**breaking**] give websocket sessions an error channel and make `.ws` work on wasm32
- *(azure)* [**breaking**] page blob listings server-side, and own the account credentials
- *(azure)* [**breaking**] bind CosmosKv to a container that already exists
- *(azure)* [**breaking**] give Service Bus a consume side and add Azure Storage queues
- *(redis)* implement the atomic KV primitives and a from_env constructor
- *(s3)* stream, range, presign and multipart, and wire every put option
- *(aws)* [**breaking**] give SQS a consume side and FIFO support, DynamoDB atomics
- *(services)* [**breaking**] report which batch messages a queue send rejected
- *(cloudflare)* close the outbound cf, static assets and service-binding props gaps
- *(macros)* [**breaking**] export the email and tail Worker handlers
- *(durable)* [**breaking**] block concurrency, target jurisdictions, and let an object opt out of blob state
- *(cloudflare)* [**breaking**] reach the depth of KV, R2, Queues, D1 and service bindings
- *(runtime)* surface the Workers execution context and request.cf
- *(services)* [**breaking**] widen object storage options and give SQL an atomic batch
- *(test)* [**breaking**] carry all seven services through TestContext and open up the verbs
- *(macros)* [**breaking**] generate a named extractor per service, not just per database
- *(services)* [**breaking**] bind rich SQL types, bound single-row fetches, share one query builder
- *(services)* stream, range and presign objects instead of buffering them
- *(services)* [**breaking**] let queues delay a send and consume by pull
- *(services)* [**breaking**] give Kv the atomic primitives and paginate its listing
- *(sse,diagnostics)* keep SSE connections alive and explain unsatisfied trait bounds
- *(static-files)* [**breaking**] stream files and answer conditional and range requests
- *(routing)* [**breaking**] mount an already-built Router with nest()
- *(responder)* add Redirect, Html and TypedHeader, and re-export CookieJar
- *(extract)* add a typed Path<T> extractor and give path parameters real OpenAPI types
- *(extract)* [**breaking**] honour the body limit in Json/Form/Multipart and deserialize repeated keys
- *(core)* [**breaking**] enforce the request body limit and refuse a second body read
- *(runtime)* [**breaking**] drain connections on Ctrl+C, install hyper's timer, add on_shutdown
- *(routing)* [**breaking**] router layers, fallbacks and build-time wiring validation
- *(core)* [**breaking**] own the middleware trait, request-body limit and wiring requirements
- *(macros)* [**breaking**] emit `source()` from #[skyzen::error] and reject inert enum `message`
- *(services)* [**breaking**] give service errors an HttpError bridge and a source chain
- *(core)* [**breaking**] preserve HTTP status through `?` and make `Error` a real error type
- *(services)* add put_with options to ObjectStorage
- *(services)* add TTL support and richer error variants to KeyValueStore

### Fixed

- *(azure)* take the platform TLS path for tiberius
- *(handler)* stop generating an unreachable map_err for a handler with no arguments
- *(macros)* say what a mismatched backend does provide
- *(macros)* compare the embedded path in its escaped literal form for Windows
- *(cli)* assert the bundle location by path components, not a slashed string
- *(cli)* match bundle paths by component so the Azure tests pass on Windows
- *(ci)* satisfy machete and the Windows dead-code gate
- *(ci)* clear the two checks a current toolchain already fails
- *(azure)* give the test SAS credential its new expires_at field
- *(runtime)* re-export the cf module under test so its types are reachable
- *(runtime,azure)* survive fresh dependency resolves and workerd placeholder cf
- *(cli)* keep Skyzen.toml optional, and stop gating a build on runtime variables
- *(azure)* [**breaking**] refuse a Service Bus receive that carries no wait
- *(azure)* release a streamed upload's staged blocks when it gives up
- *(azure)* settle by sequence number, read 410 as a missing queue, block streamed uploads
- *(azure)* drop an unverifiable peek-lock cap and stop coupling `get` to an ETag
- *(docs)* correct three spellings the typos job flags
- *(openapi)* make the feature-off schema probe genuinely const
- *(routing)* keep a mounted router's path rooted when the prefix takes the slash
- *(openapi)* gate the Serialize import on the feature that uses it
- *(core)* fall back to the status number when it has no canonical reason
- *(examples,docs)* drop the `map_err` tax now that service errors carry a status
- *(extract)* [**breaking**] surface the real parse failure in Json, Form, Query and Multipart rejections
- *(cli)* force LF for assets embedded into generated projects
- *(ci)* repair lint, feature-matrix and workerd jobs
- *(cloudflare-admin)* honest crate description, pruned errors, into_result tests
- *(cloudflare)* durable persistence, SQL integer safety, D1 and header fixes
- *(cloudflare)* repair queue payload encoding, KV pagination/TTL, R2 metadata
- *(cli)* keep --dry-run read-only and stop leaking test temp dirs
- *(cli)* wire queue/scheduled worker exports and repair broken templates

### Other

- state where Azure SQL and a named RDS cluster are declared
- *(macros)* fix a typo in the Cosmos DB wiring comment
- document every backend a manifest can now declare
- correct four API shapes the guides had wrong
- *(examples)* take path parameters as `Path<T>`, not as strings
- make every documented claim match the shipped code
- *(services)* own the queue envelope codec in one place
- assert on emptiness in the form clippy asks for
- *(runtime)* make the consumer test driver future Send
- drop unused async from await-free trait impls
- the native queue cell contradicted the manifest that wires SQS natively
- *(aws)* say what a whole-chunk SQS batch failure loses
- *(ci)* exercise the execution context on the real workerd runtime
- *(services)* [**breaking**] delete MaybeSend and generate the object-safe service layer
- *(test)* encode form bodies with the same crate the framework decodes them with
- cover the new extractors end to end and make the docs match what ships
- *(middleware)* state that the body limit is advertised, not yet enforced
- describe the middleware trait, layers, fallbacks and wiring validation
- *(macros)* document the #[skyzen::error] attributes, including #[source]
- *(tests)* satisfy clippy::missing_const_for_fn in the new regression test
- [**breaking**] render and log endpoint errors through one shared pair of helpers
- Rewrite README and AGENTS.md
- Merge pull request #10 from zen-rs/main
- make the wasm modules clippy-clean
- drop stale CfDurableSqlite references after its removal
- Merge branch 'worktree-agent-a1962c2303a9353eb' into claude/skyzen-production-readiness-8kc2dg
- *(cloudflare)* dedupe JS-handle boilerplate and make the wasm build warning-free

## [0.1.2](https://github.com/zen-rs/skyzen/compare/v0.1.1...v0.1.2) - 2026-08-19

### Added

- *(macros)* interpolate fields in #[skyzen::error] messages

### Fixed

- *(license)* dual-license the root crate like the rest of the workspace
- *(cloudflare)* drop unnecessary mut on durable router binding

### Other

- correct README extractor list and OpenAPI gating
- add AGENTS.md and ignore .codex/
- rewrite README

## [0.1.1](https://github.com/zen-rs/skyzen/compare/v0.1.0...v0.1.1) - 2025-12-10

### Other

- Update description
- Add websocket tests and dev deps

## [0.1.0](https://github.com/zen-rs/skyzen/releases/tag/v0.1.0) - 2025-12-09

### Added

- enhance WebSocket support with WASM integration and JSON message handling
- enhance WebSocket functionality with JSON support and split functionality
- implement native and wasm WebSocket support with shared types
- add WebSocket echo server and health check endpoint
- enhance WebSocket testing with protocol negotiation and request handling
- add logging for Skyzen application startup
- enhance OpenAPI support with deprecation handling and new examples
- migrate logging from `log` to `tracing` for improved observability
- add comprehensive article API with CRUD operations and OpenAPI documentation
- update OpenAPI schema handling to use BTreeMap for schema collectors and add RegisterSchemas trait
- enhance OpenAPI macro to support schema collectors and improve schema handling
- add Redoc API documentation endpoint and enhance route node handler chaining
- add support for #[ignore] and #[proxy] attributes in OpenAPI macro
- enhance OpenAPI macro to support schema generation and improve type handling
- introduce IgnoreOpenApi wrapper and update OpenApiSchema to return Option<RefOr<Schema>>
- add CI workflow for Rust with formatting, linting, and testing steps
- add OpenAPI support with new macros and documentation generation
- add multipart extractor for handling multipart/form-data requests
- enhance Extractor trait to require 'static bound for improved safety and consistency
- enhance logging initialization options and improve handler trait definition
- enhance logging initialization with color-eyre and tracing, add examples for native and worker modes
- enhance dependency configurations, improve extractor and responder traits, and add logging initialization
- Update wasm-bindgen CLI version, enhance worker configuration, and improve request/response handling
- Implement static file serving with StaticDir
- add repository guidelines and improve code structure, enhance error handling, and refine response handling
- enhance project metadata, improve dependency management, and refine HTTP server implementation
- update dependencies and improve HTTP response handling

### Fixed

- add feature flag configuration for hyper in embed_hyper example
- correct spelling of 'programmable' in router method
- make rt feature no-op on WASM targets
- handle WebSocket upgrade responses in WASM runtime
- update dependencies in Cargo.toml and improve path sanitization in tests
- enhance CI workflow with additional jobs for linting, coverage, and security audit
- add missing const allowance for register_responder_schemas_for function
- improve documentation for OpenAPI functions and reorganize WebSocket imports
- enhance feature flags usage, improve WebSocket handling, and refine error types
- update dependencies, improve executor handling, and add hyper example
- update dependencies and improve WebSocket handling in native module
- reorganize http_kit imports for better clarity and structure
- remove broken trybuild tests and ignore skyzen-core doctests
- ensure proper option wrapping for WebSocketConfig in from_raw_socket method
- remove unnecessary option wrapping for WebSocketConfig in from_raw_socket method
- update http-kit dependency to version 0.4
- run formatter
- Remove misuse of `DefaultExecutor`
- update OpenApi debug implementation to mask operations field
- update visibility of json module in responder
- update HttpError status methods to return Option<StatusCode>
- update code comments to remove ignore syntax for code blocks
- fix document test

### Other

- remove unused minimal Linux configuration and hyper feature flag from embed_hyper example
- add typos.toml to allow Flate (DEFLATE compression)
- Fix typos
- update CI and release workflows, add test workflow, and modify dependencies
- update code examples in error module to use skyzen_core::StatusCode
- fix code block formatting in error module examples
- update README to enhance clarity and structure, add examples for routing and WebSocket support
- enhance Hyper executor implementation and add HTTP/2 support in native runtime
- enhance async support in Cargo.toml and update WebSocket handling in native.rs
- rename WebSocket feature to 'ws' and update related documentation
- update feature flags for WebSocket support and add procedural macros for Skyzen framework
- update WebSocket message handling to use Option for text and binary messages
- update WebSocket send_text method to use ByteStr instead of String
- improve OpenAPI metadata handling and WebSocket message types
- update dependencies and improve error handling
- enhance authentication middleware and WebSocket configuration
- improve WebSocket upgrade handling and error reporting
- update dependencies and improve authentication middleware
- remove AGENTS.md and add CLAUDE.md for updated project guidelines
- update dependencies and enhance WebSocket support
- Refactor OpenAPI schema handling and remove unused code
- remove conditional compilation for OpenAPI responder implementations
- remove conditional compilation for OpenAPI schema collector functions
- Refactor OpenAPI integration and remove unused code
- remove unused binary target for test migration
- simplify error handling in openapi macro and update imports in builtins
- update OpenApi schema handling and improve type definitions
- improve code formatting and organization across multiple files
- add module documentation for form, json, multipart, and state utilities
- Refactor routing and error handling in the Skyzen framework
- update utoipa and utoipa-redoc dependencies; enhance OpenAPI redoc endpoint functionality
- Refactor error handling and OpenAPI schema generation
- Reconstruct workspace & add lints
- Refactor skyzen service and middleware for improved performance and clarity
- export some error types
- Client IP extractor implement
- Slimmer code
- Add `into_response` method for `Responder`
- routing improvement
- new http-kit api and new test framework
- move  to responder
- Handler shouldn't transform to `Middleware` directly
- run `cargo fmt` and fix document tests
- cargo fmt
- move the method of creating SSE channel
- write test for SSE
- export Sse
- move test to a single module
- make some features optional
- Server-Sent event implement
- dependency update
- move skyzen to a subfolder
- Hyper backend
- The initial implement of skyzen crate
- Core implement
