# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.8.0](https://github.com/zen-rs/skyzen/compare/cloudflare/v0.7.0...cloudflare/v0.8.0) - 2026-12-09

### Other

- release

## [0.7.0](https://github.com/zen-rs/skyzen/compare/cloudflare/v0.6.1...cloudflare/v0.7.0) - 2026-11-30

### Added

- *(storage,s3)* add conditional puts and S3StorageBuilder
- *(durable)* [**breaking**] keep a Durable Object resident while a guard is held

### Other

- Merge branch 'main' into perf/173-hotpath
- trim per-request dispatch, extension, and log overhead on the hot path

## [0.6.0](https://github.com/zen-rs/skyzen/compare/cloudflare/v0.5.2...cloudflare/v0.6.0) - 2026-11-11

### Added

- *(middleware)* RequestId, Trace and MatchedPath ([#162](https://github.com/zen-rs/skyzen/pull/162))

## [0.5.0](https://github.com/zen-rs/skyzen/compare/skyzen-cloudflare-v0.4.4...skyzen-cloudflare-v0.5.0) - 2026-10-27

### Added

- *(services)* expose native durable storage sync ([#103](https://github.com/zen-rs/skyzen/pull/103))
- [**breaking**] adopt sqlx 0.9 and stop forcing sqlx backends on leaf crates ([#99](https://github.com/zen-rs/skyzen/pull/99))

### Fixed

- *(cloudflare)* render a rejected fetch's JS error message, not its JsValue Debug ([#100](https://github.com/zen-rs/skyzen/pull/100))

### Other

- Merge main back into dev after 0.4.4

## [0.4.0](https://github.com/zen-rs/skyzen/compare/skyzen-cloudflare-v0.3.0...skyzen-cloudflare-v0.4.0) - 2026-09-18

### Added

- [**breaking**] keep a Durable Object's struct alive for the instance

### Other

- Merge main back into dev after the v0.3.0 release

## [0.3.0](https://github.com/zen-rs/skyzen/compare/skyzen-cloudflare-v0.2.1...skyzen-cloudflare-v0.3.0) - 2026-09-05

### Fixed

- *(cloudflare)* send queue messages as a Uint8Array view

### Other

- describe the unified secret system
- *(cloudflare)* [**breaking**] expose CfSecret returning skyzen::Secret

## [0.2.1](https://github.com/zen-rs/skyzen/compare/skyzen-cloudflare-v0.2.0...skyzen-cloudflare-v0.2.1) - 2026-08-29

### Other

- updated the following local packages: skyzen

## [0.2.0](https://github.com/zen-rs/skyzen/compare/skyzen-cloudflare-v0.1.1...skyzen-cloudflare-v0.2.0) - 2026-08-27

### Added

- *(ws)* [**breaking**] give websocket sessions an error channel and make `.ws` work on wasm32
- *(cloudflare)* close the outbound cf, static assets and service-binding props gaps
- *(macros)* [**breaking**] export the email and tail Worker handlers
- *(durable)* [**breaking**] block concurrency, target jurisdictions, and let an object opt out of blob state
- *(cloudflare)* [**breaking**] reach the depth of KV, R2, Queues, D1 and service bindings
- *(services)* [**breaking**] widen object storage options and give SQL an atomic batch
- *(services)* [**breaking**] bind rich SQL types, bound single-row fetches, share one query builder
- *(services)* [**breaking**] give Kv the atomic primitives and paginate its listing
- *(runtime)* [**breaking**] drain connections on Ctrl+C, install hyper's timer, add on_shutdown
- *(services)* [**breaking**] give service errors an HttpError bridge and a source chain

### Fixed

- *(docs)* correct three spellings the typos job flags
- *(cloudflare)* durable persistence, SQL integer safety, D1 and header fixes
- *(cloudflare)* repair queue payload encoding, KV pagination/TTL, R2 metadata

### Other

- correct four API shapes the guides had wrong
- make every documented claim match the shipped code
- drop unused async from await-free trait impls
- [**breaking**] render and log endpoint errors through one shared pair of helpers
- Merge pull request #10 from zen-rs/main
- *(cloudflare)* dedupe JS-handle boilerplate and make the wasm build warning-free

## [0.1.1](https://github.com/zen-rs/skyzen/compare/skyzen-cloudflare-v0.1.0...skyzen-cloudflare-v0.1.1) - 2026-08-19

### Fixed

- *(cloudflare)* drop unnecessary mut on durable router binding

## [0.1.0](https://github.com/zen-rs/skyzen/releases/tag/skyzen-cloudflare-v0.1.0) - 2026-07-10

### Added

- *(cloudflare)* export durable objects and add send-safe fetch

### Other

- Centralize peer addr and improve error handling
- Add Cloudflare helpers and bump WASM deps
- Commit remaining Cloudflare and SQL workspace changes
- Add Cloudflare cache and send-safe futures
- Expose wasm env in durable object requests
- Refactor database API around sqlx-style Db
- Implement portable serverless services and CLI workflow
- Add Durable Object services and Cloudflare glue
- Add per-crate README, docs, and examples
- Fix CI failures across wasm, features, audit, and deps
- Refactor CLI and Cloudflare provider, add helpers
- Improve Azure blob listing, CLI args and headers
- Add Cloudflare DB support and datasource sugar
- Add services abstraction layer with platform implementations
