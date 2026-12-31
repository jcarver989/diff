# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.11.0](https://github.com/jcarver989/diff/compare/clankerdiff-watch-v0.10.19...clankerdiff-watch-v0.11.0) - 2026-12-31

### Fixed

- align headless Diff crates on 0.11 and coordinate future releases

## [0.10.19](https://github.com/jcarver989/diff/compare/clankerdiff-watch-v0.10.18...clankerdiff-watch-v0.10.19) - 2026-12-26

### Other

- *(deps)* declare required Tokio features in each native library

## [0.10.18](https://github.com/jcarver989/diff/compare/clankerdiff-watch-v0.10.17...clankerdiff-watch-v0.10.18) - 2026-12-23

### Other

- updated the following local packages: clankerdiff-core, clankerdiff-git

## [0.10.17](https://github.com/jcarver989/diff/compare/clankerdiff-watch-v0.10.16...clankerdiff-watch-v0.10.17) - 2026-12-16

### Added

- review all branch changes from the merge base ([#192](https://github.com/jcarver989/diff/pull/192))

## [0.10.16](https://github.com/jcarver989/diff/compare/clankerdiff-watch-v0.10.15...clankerdiff-watch-v0.10.16) - 2026-12-15

### Added

- show OS notifications for DMs, mentions and followed thread replies ([#253](https://github.com/jcarver989/diff/pull/253))

## [0.10.15](https://github.com/jcarver989/diff/compare/clankerdiff-watch-v0.10.14...clankerdiff-watch-v0.10.15) - 2026-12-10

### Other

- updated the following local packages: clankerdiff-fswatch

## [0.10.14](https://github.com/jcarver989/diff/compare/clankerdiff-watch-v0.10.13...clankerdiff-watch-v0.10.14) - 2026-12-09

### Other

- updated the following local packages: clankerdiff-core, clankerdiff-git

## [0.10.13](https://github.com/jcarver989/diff/compare/clankerdiff-watch-v0.10.12...clankerdiff-watch-v0.10.13) - 2026-12-09

### Other

- updated the following local packages: clankerdiff-core, clankerdiff-git

## [0.10.12](https://github.com/jcarver989/diff/compare/clankerdiff-watch-v0.10.11...clankerdiff-watch-v0.10.12) - 2026-12-08

### Other

- updated the following local packages: clankerdiff-core, clankerdiff-git

## [0.10.11](https://github.com/jcarver989/diff/compare/clankerdiff-watch-v0.10.10...clankerdiff-watch-v0.10.11) - 2026-12-05

### Other

- Share filesystem watching and make LSP startup resilient ([#174](https://github.com/jcarver989/diff/pull/174))

### Breaking changes

- Remove the `file_watcher` module (`FileWatcher`, `NotifyFileWatcher`, `FakeFileWatcher`); use `clankerdiff_fswatch::TreeWatcher` directly. `WatchError::FileWatch` now wraps `TreeWatchError` (re-exported from this crate) instead of `FileWatchError`, so exhaustive matches must also handle `TreeWatchError::Stopped`.
- Replace the `test-support` constructor `RepositoryWatcher::spawn_with_fake_watcher(repository, target, base)` with `RepositoryWatcher::spawn_with_watcher(repository, target, base, watcher)`, which takes any `TreeWatcher`, including one built from a channel with `TreeWatcher::from(receiver)`.

## [0.10.10](https://github.com/jcarver989/diff/compare/clankerdiff-watch-v0.10.9...clankerdiff-watch-v0.10.10) - 2026-12-03

### Fixed

- *(watch)* keep serving requests after file notifications stop
- *(watch)* preserve file watches across directory churn

## [0.10.9](https://github.com/jcarver989/diff/compare/clankerdiff-watch-v0.10.8...clankerdiff-watch-v0.10.9) - 2026-12-01

### Added

- *(watch)* publish base changes across review targets

### Other

- *(release)* version crates independently

## [0.10.7](https://github.com/jcarver989/diff/compare/clankerdiff-watch-v0.10.6...clankerdiff-watch-v0.10.7) - 2026-11-30

### Fixed

- *(watch)* anchor commit stacks on the session's split point ([#168](https://github.com/jcarver989/diff/pull/168))

## [0.8.1](https://github.com/jcarver989/diff/compare/clankerdiff-watch-v0.8.0...clankerdiff-watch-v0.8.1) - 2026-10-31

### Added

- browse every repository file and rework the viewer toolbar ([#125](https://github.com/jcarver989/diff/pull/125))

## [0.7.0](https://github.com/jcarver989/diff/compare/clankerdiff-watch-v0.6.0...clankerdiff-watch-v0.7.0) - 2026-10-29

### Added

- shared keymap, toolbar and command palette across the TUI and desktop ([#115](https://github.com/jcarver989/diff/pull/115))

## [0.4.0](https://github.com/jcarver989/diff/compare/clankerdiff-watch-v0.3.3...clankerdiff-watch-v0.4.0) - 2026-10-26

### Other

- util/ui/diff crate layout, remote machines and framer-generated config ([#104](https://github.com/jcarver989/diff/pull/104))

## [0.3.0](https://github.com/jcarver989/diff/compare/clankerdiff-watch-v0.2.1...clankerdiff-watch-v0.3.0) - 2026-09-18

### Added

- Remote diff support  ([#64](https://github.com/jcarver989/diff/pull/64))

## [0.1.7](https://github.com/jcarver989/diff/compare/clankerdiff-watch-v0.1.6...clankerdiff-watch-v0.1.7) - 2026-09-10

### Fixed

- watch repository directories reliably ([#34](https://github.com/jcarver989/diff/pull/34))

## [0.1.6](https://github.com/jcarver989/diff/compare/clankerdiff-watch-v0.1.5...clankerdiff-watch-v0.1.6) - 2026-09-10

### Fixed

- retain repository snapshots and defer interactive updates ([#33](https://github.com/jcarver989/diff/pull/33))

## [0.1.1](https://github.com/jcarver989/diff/compare/clankerdiff-watch-v0.1.0...clankerdiff-watch-v0.1.1) - 2026-09-09

### Other

- Crate libs.  ([#17](https://github.com/jcarver989/diff/pull/17))

## [0.1.0](https://github.com/jcarver989/diff/releases/tag/clankerdiff-watch-v0.1.0) - 2026-09-08

### Added

- *(diff-watch)* Add diff-watch crate for fs changes backed by notify lib
- *(diff-watch)* Scaffold new crate and add FileWatcher trait and implementation + fake

### Fixed

- *(diff-gpui)* stop theme picker scroll from reaching background content ([#9](https://github.com/jcarver989/diff/pull/9))

### Other

- rename crates to have clankerdiff prefix
- *(diff-git)* Start to cleanup api a bit
