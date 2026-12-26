# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.10.13](https://github.com/jcarver989/diff/compare/clankerdiff-lspd-v0.10.12...clankerdiff-lspd-v0.10.13) - 2026-12-26

### Other

- *(deps)* declare required Tokio features in each native library

## [0.10.12](https://github.com/jcarver989/diff/compare/clankerdiff-lspd-v0.10.11...clankerdiff-lspd-v0.10.12) - 2026-12-15

### Other

- updated the following local packages: clankerdiff-fswatch

## [0.10.11](https://github.com/jcarver989/diff/compare/clankerdiff-lspd-v0.10.10...clankerdiff-lspd-v0.10.11) - 2026-12-10

### Other

- updated the following local packages: clankerdiff-fswatch

## [0.10.10](https://github.com/jcarver989/diff/compare/clankerdiff-lspd-v0.10.9...clankerdiff-lspd-v0.10.10) - 2026-12-05

### Other

- Share filesystem watching and make LSP startup resilient ([#174](https://github.com/jcarver989/diff/pull/174))

### Breaking changes

- `DaemonError::LspStartFailed(String)` replaces `LspSpawnFailed(String)` and `LspInitializeFailed`. Match the new variant for candidate startup failures; `LspInitializeTimedOut` remains distinct.

## [0.10.9](https://github.com/jcarver989/diff/compare/clankerdiff-lspd-v0.10.8...clankerdiff-lspd-v0.10.9) - 2026-12-01

### Other

- *(release)* version crates independently

## [0.10.7](https://github.com/jcarver989/diff/compare/clankerdiff-lspd-v0.10.6...clankerdiff-lspd-v0.10.7) - 2026-11-30

### Other

- update Cargo.toml dependencies

## [0.10.1](https://github.com/jcarver989/diff/compare/clankerdiff-lspd-v0.10.0...clankerdiff-lspd-v0.10.1) - 2026-11-17

### Other

- Migrate Diff to published Rouge crates ([#140](https://github.com/jcarver989/diff/pull/140))

## [0.8.3](https://github.com/jcarver989/diff/compare/clankerdiff-lspd-v0.8.2...clankerdiff-lspd-v0.8.3) - 2026-11-02

### Fixed

- *(lspd)* pull stale diagnostics only when the workspace is queried ([#129](https://github.com/jcarver989/diff/pull/129))

## [0.8.0](https://github.com/jcarver989/diff/compare/clankerdiff-lspd-v0.7.1...clankerdiff-lspd-v0.8.0) - 2026-10-29

### Added

- bound the GPUI diff preview and cap the lspd log ([#123](https://github.com/jcarver989/diff/pull/123))

## [0.7.0](https://github.com/jcarver989/diff/compare/clankerdiff-lspd-v0.6.0...clankerdiff-lspd-v0.7.0) - 2026-10-29

### Added

- shared keymap, toolbar and command palette across the TUI and desktop ([#115](https://github.com/jcarver989/diff/pull/115))
