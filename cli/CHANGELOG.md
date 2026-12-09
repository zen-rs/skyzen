# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.8.0](https://github.com/zen-rs/skyzen/compare/cli/v0.7.0...cli/v0.8.0) - 2026-12-09

### Other

- *(deps)* [**breaking**] update http-kit crates to 0.9.0 and zenwave to 0.14.0
- *(cli)* replace anyhow with thiserror CliError

## [0.7.0](https://github.com/zen-rs/skyzen/compare/cli/v0.6.1...cli/v0.7.0) - 2026-11-30

### Added

- *(durable)* [**breaking**] keep a Durable Object resident while a guard is held
- *(cli)* run the native service unprivileged, with its variables in an EnvironmentFile
- *(cli)* apply [native.linux] with `skyzen deploy --provider native`
- *(core)* share the io_uring NAPI registration with skyzen doctor
- *(cli)* report the zero-copy locked-memory limit in skyzen doctor
- *(runtime)* [**breaking**] serve on http-kit 0.8 and zenwave 0.12 with operator io_uring settings
- *(cli)* report Linux acceleration in skyzen doctor
- *(core)* [**breaking**] build Upgraded from a connection's halves, spliceable on Linux

### Fixed

- *(aws)* carry the SDK's timeouts on each request
- *(cli)* import Context for every Linux-only helper of the native deploy
- *(cli)* build the native deploy only for Linux
- *(runtime)* box the TLS handshake future the connection task awaits

### Other

- Drop unused_dependencies from scaffold templates and keep the example at warn
- replace the cargo-machete job with cargo::unused_dependencies
- *(cli)* take map_or_default for the NIC interrupt lookup
- Merge remote-tracking branch 'origin/main' into perf/163-ring-inc
- *(deps)* take zenwave and executor-core from git, drop the patch section

## [0.6.0](https://github.com/zen-rs/skyzen/compare/cli/v0.5.2...cli/v0.6.0) - 2026-11-11

### Added

- *(cli)* precompress static files in skyzen build

### Fixed

- *(azure)* take an error status from zenwave 0.10 as the response it is
- *(aws)* [**breaking**] do the AWS SDK's I/O on zenwave's native backend
- *(services)* [**breaking**] run sqlx on its runtime-neutral smol runtime

### Other

- move zenwave to 0.10.1
- *(cli)* build the expected precompress path with the platform separator
- depend on http-kit 0.5 and zenwave 0.9
- *(azure)* dogfood zenwave for outbound HTTP ([#159](https://github.com/zen-rs/skyzen/pull/159))

## [0.5.2](https://github.com/zen-rs/skyzen/compare/skyzen-cli-v0.5.1...skyzen-cli-v0.5.2) - 2026-11-05

### Fixed

- reach database drivers, sqlx runtimes and TLS only through features

## [0.5.0](https://github.com/zen-rs/skyzen/compare/skyzen-cli-v0.4.4...skyzen-cli-v0.5.0) - 2026-10-27

### Added

- *(durable)* [**breaking**] require every DurableObject to declare PERSIST
- [**breaking**] adopt sqlx 0.9 and stop forcing sqlx backends on leaf crates ([#99](https://github.com/zen-rs/skyzen/pull/99))
- *(cli)* add deploy --upload-only for wrangler versions upload ([#98](https://github.com/zen-rs/skyzen/pull/98))

### Other

- Merge main back into dev after 0.4.4

## [0.4.4](https://github.com/zen-rs/skyzen/compare/skyzen-cli-v0.4.3...skyzen-cli-v0.4.4) - 2026-09-27

### Fixed

- *(cloudflare)* share one wasm instance and replace it only when poisoned ([#93](https://github.com/zen-rs/skyzen/pull/93))

## [0.4.3](https://github.com/zen-rs/skyzen/compare/skyzen-cli-v0.4.2...skyzen-cli-v0.4.3) - 2026-09-27

### Fixed

- *(cloudflare)* never share a wasm instance between live invocations ([#88](https://github.com/zen-rs/skyzen/pull/88))

### Other

- merge main back into dev after the 0.4.2 release

## [0.4.2](https://github.com/zen-rs/skyzen/compare/skyzen-cli-v0.4.1...skyzen-cli-v0.4.2) - 2026-09-25

### Fixed

- *(scaffold)* pin the generated project's utoipa to skyzen's major line
- *(cloudflare)* recover the wasm instance after a hard abort
- *(cli)* ignore read events in the dev watcher

## [0.4.0](https://github.com/zen-rs/skyzen/compare/skyzen-cli-v0.3.0...skyzen-cli-v0.4.0) - 2026-09-18

### Added

- [**breaking**] keep a Durable Object's struct alive for the instance

### Other

- Merge main back into dev after the v0.3.0 release

## [0.3.0](https://github.com/zen-rs/skyzen/compare/skyzen-cli-v0.2.1...skyzen-cli-v0.3.0) - 2026-09-05

### Added

- *(cli)* [**breaking**] deliver runtime variables to Azure app settings
- *(cli)* deliver runtime variables to Lambda through the SDK
- *(cli)* deliver [[secret]] values to Cloudflare over stdin
- *(manifest)* [**breaking**] make secrets a portable capability with `[[secret]]`

### Fixed

- *(cli)* pin the scaffolded compatibility_date instead of reading the clock

### Other

- Merge pull request #50 from zen-rs/feat/skyzen-openapi-command
- Merge pull request #48 from zen-rs/feat/openapi-on-wasm
- *(cli)* join the wrangler config path the way the plan does
- describe the unified secret system
- *(cli)* plans are ordered steps with typed stdin
- *(cli)* resolve runtime variables through one Environment

## [0.2.1](https://github.com/zen-rs/skyzen/compare/skyzen-cli-v0.2.0...skyzen-cli-v0.2.1) - 2026-08-29

### Added

- *(cli)* refuse committed secrets on CLI load
- *(manifest)* interpolate deploy-time environment placeholders

## [0.2.0](https://github.com/zen-rs/skyzen/compare/skyzen-cli-v0.1.0...skyzen-cli-v0.2.0) - 2026-08-27

### Added

- *(manifest)* let an rds-data wiring name the cluster it addresses
- *(manifest)* wire Azure SQL from a [native.database] declaration
- *(cli)* install, preflight and report every declarative backend
- *(cli)* give the api template a database and a migration to apply
- *(cli)* report D1 migration status instead of refusing to
- *(services)* portable SQL migrations, embedded and applied on every backend
- *(deploy)* serve AWS Lambda and Azure Functions from the same binary
- *(cli)* add d1 migrations and forward runner arguments from dev
- *(cli)* [**breaking**] rebuild the command surface, the wrangler renderer and the dev loop
- *(manifest)* [**breaking**] one typed Skyzen.toml schema for the CLI and the macros

### Fixed

- *(cli)* assert the bundle location by path components, not a slashed string
- *(cli)* match bundle paths by component so the Azure tests pass on Windows
- *(ci)* satisfy machete and the Windows dead-code gate
- *(cli)* keep Skyzen.toml optional, and stop gating a build on runtime variables
- *(cli)* keep --dry-run read-only and stop leaking test temp dirs
- *(cli)* wire queue/scheduled worker exports and repair broken templates

### Other

- make every documented claim match the shipped code
- assert on emptiness in the form clippy asks for

## [0.1.0](https://github.com/zen-rs/skyzen/releases/tag/skyzen-cli-v0.1.0) - 2026-07-10

### Added

- *(cloudflare)* export durable objects and add send-safe fetch

### Fixed

- *(cli)* build scaffold test patch section with toml_edit
- *(cli)* scope unix-only imports to avoid unused-import error on Windows
- *(ci)* correct typo and make scaffold test fetch deps

### Other

- Centralize peer addr and improve error handling
- Add Cloudflare helpers and bump WASM deps
- Prune Providers and Expand HTTP Support
- Improve framework test coverage
- Commit remaining Cloudflare and SQL workspace changes
- Add formal Cloudflare worker build pipeline
- Implement portable serverless services and CLI workflow
- Add per-crate README, docs, and examples
- Support Cloudflare Durable Objects migrations
- Switch native runtime to smol and update deps
- Refactor CLI and Cloudflare provider, add helpers
- Improve Azure blob listing, CLI args and headers
- Add CLI for local emulation and deployment
