# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.5.0](https://github.com/zen-rs/skyzen/compare/redis/v0.4.1...redis/v0.5.0) - 2026-12-09

### Other

- *(deps)* [**breaking**] update http-kit crates to 0.9.0 and zenwave to 0.14.0

## [0.4.1](https://github.com/zen-rs/skyzen/compare/redis/v0.4.0...redis/v0.4.1) - 2026-11-30

### Other

- Drop the `get` route-builder alias
- *(runtime)* register the receive ring for incremental consumption

## [0.4.0](https://github.com/zen-rs/skyzen/compare/redis/v0.3.1...redis/v0.4.0) - 2026-11-11

### Added

- *(middleware)* RateLimit — fixed-window counter over portable KV ([#169](https://github.com/zen-rs/skyzen/pull/169))

### Fixed

- *(redis)* [**breaking**] run the connection on redis's smol runtime
- *(redis)* make rediss:// actually negotiate TLS ([#145](https://github.com/zen-rs/skyzen/pull/145))

### Other

- *(redis)* make the compio handshake test assert what it claims
- *(redis)* make the rediss handshake test deterministic

## [0.3.1](https://github.com/zen-rs/skyzen/compare/skyzen-redis-v0.3.0...skyzen-redis-v0.3.1) - 2026-11-05

### Other

- updated the following local packages: skyzen-services

## [0.3.0](https://github.com/zen-rs/skyzen/compare/skyzen-redis-v0.2.1...skyzen-redis-v0.3.0) - 2026-10-27

### Added

- [**breaking**] adopt sqlx 0.9 and stop forcing sqlx backends on leaf crates ([#99](https://github.com/zen-rs/skyzen/pull/99))

## [0.2.1](https://github.com/zen-rs/skyzen/compare/skyzen-redis-v0.2.0...skyzen-redis-v0.2.1) - 2026-09-05

### Other

- updated the following local packages: skyzen-services

## [0.2.0](https://github.com/zen-rs/skyzen/compare/skyzen-redis-v0.1.0...skyzen-redis-v0.2.0) - 2026-08-27

### Added

- *(redis)* implement the atomic KV primitives and a from_env constructor
- *(services)* [**breaking**] give Kv the atomic primitives and paginate its listing
- *(services)* [**breaking**] give service errors an HttpError bridge and a source chain

### Fixed

- *(ci)* repair lint, feature-matrix and workerd jobs
- *(redis)* make runtime features exclusive, escape scan globs, add TTL

### Other

- make every documented claim match the shipped code

## [0.1.0](https://github.com/zen-rs/skyzen/releases/tag/skyzen-redis-v0.1.0) - 2026-07-10

### Other

- Add per-crate README, docs, and examples
- Fix CI failures across wasm, features, audit, and deps
- Improve Azure blob listing, CLI args and headers
- Add services abstraction layer with platform implementations
