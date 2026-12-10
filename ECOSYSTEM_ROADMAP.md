# Roadmap — udfkit

Part of the [AI Video Production OS](https://github.com/kajisho5/AI-video-production-OS/blob/main/docs/ecosystem/ROADMAP.md) ecosystem: department **納品 (Delivery)**, status `active`, optional component.
Written from a read-only audit of this repository on 2026-10-30. Each step below is meant to be one pull request; tick it off by linking the PR.

## Where it stands

v0.3.0, UDF image writer, CLI info, checksum manifest and `verify`, a UDF volume name in any letters. Python 3.11+ stdlib, unittest, CI on Ubuntu + macOS. Optional component (installed with --with-optional). oncemore vendors this library.

## What this repository owns

`ecosystem.json` gives each job to exactly one repository. Work outside this list belongs to its owner and is handed over, not re-implemented.

| Owned job | Status | Note |
|---|---|---|
| ディスクイメージ(UDF) | done |  |

## Wiring

Not reachable from the agent; encodes with ffmpeg directly.

## Steps

- [x] **1. (optional) Contract in the OS schema** — skill_id, version, provides[]
  - Done when: validates against the OS schema
- [x] **2. Checksum manifest and read-back verify** ([#13](https://github.com/kajisho5/udfkit/pull/13)) — the image's SHA-256 and a per-file manifest written beside it, and `verify IMAGE` reading the image back against them. Field review 2026-11-05 (Velisa ROADMAP, third round)
  - なぜ要るか：プレス・複製に出すディスクイメージが壊れていないことを、納品書と一緒に示せる
  - Done when: a corrupted byte in a fixture image fails verify with the file it belongs to

## Boundaries

Vendored by oncemore (`oncemore/_vendor/`).

---
Engine for every media operation: [ffmpeg-skill](https://github.com/kajisho5/ffmpeg-skill) (42 tools, treated as complete). Orchestrator: [video-production-agent](https://github.com/kajisho5/video-production-agent).
