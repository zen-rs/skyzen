# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.5.0](https://github.com/zen-rs/skyzen/compare/s3/v0.4.1...s3/v0.5.0) - 2026-12-09

### Other

- *(deps)* [**breaking**] update http-kit crates to 0.9.0 and zenwave to 0.14.0

## [0.4.1](https://github.com/zen-rs/skyzen/compare/s3/v0.4.0...s3/v0.4.1) - 2026-11-30

### Added

- *(storage,s3)* add conditional puts and S3StorageBuilder

### Other

- *(runtime)* register the receive ring for incremental consumption

## [0.4.0](https://github.com/zen-rs/skyzen/compare/s3/v0.3.1...s3/v0.4.0) - 2026-11-11

### Added

- *(aws)* pool an SDK client's connections on the thread that uses it

### Fixed

- *(aws)* [**breaking**] fetch credentials on the coordinating thread's pools
- *(s3)* do the S3 client's I/O on zenwave's native backend

## [0.3.1](https://github.com/zen-rs/skyzen/compare/skyzen-s3-v0.3.0...skyzen-s3-v0.3.1) - 2026-11-05

### Other

- updated the following local packages: skyzen-services

## [0.3.0](https://github.com/zen-rs/skyzen/compare/skyzen-s3-v0.2.1...skyzen-s3-v0.3.0) - 2026-10-27

### Added

- [**breaking**] adopt sqlx 0.9 and stop forcing sqlx backends on leaf crates ([#99](https://github.com/zen-rs/skyzen/pull/99))

## [0.2.1](https://github.com/zen-rs/skyzen/compare/skyzen-s3-v0.2.0...skyzen-s3-v0.2.1) - 2026-09-05

### Other

- updated the following local packages: skyzen-services

## [0.2.0](https://github.com/zen-rs/skyzen/compare/skyzen-s3-v0.1.0...skyzen-s3-v0.2.0) - 2026-08-27

### Added

- *(s3)* stream, range, presign and multipart, and wire every put option
- *(services)* [**breaking**] widen object storage options and give SQL an atomic batch
- *(services)* [**breaking**] give service errors an HttpError bridge and a source chain

### Fixed

- *(azure)* give the test SAS credential its new expires_at field
- *(s3)* surface full AWS error context and precise not-found detection

### Other

- make every documented claim match the shipped code

## [0.1.0](https://github.com/zen-rs/skyzen/releases/tag/skyzen-s3-v0.1.0) - 2026-07-10

### Fixed

- *(deps)* clear RustSec advisories and drop unused dependency

### Other

- Add per-crate README, docs, and examples
- Add services abstraction layer with platform implementations
