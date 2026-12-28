# Third-Party Notices & License Attributions

## 1. FoxLoader License (Owner Decision — 2026-12-28)

**FoxLoader (Ermiya Download Manager)** is distributed under the permissive **MIT License** (see `LICENSE`).
Any derivative work or adapted source code should preserve attribution to:

- **Project:** FoxLoader (Ermiya Download Manager)
- **Author:** Ermiya Heidari
- **Repository:** https://github.com/erm-iya/FoxLoader
- **Website:** https://ermiya-h.ir

---

## 2. Architectural Inspirations & Third-Party References

- **Mister Download Manager (MDM)**
  - **Author:** Ahmed Nefzaoui
  - **Repository:** https://github.com/anefzaoui/misterdownloadmanager
  - **Upstream License:** GNU General Public License v3.0 or later (GPL-3.0-or-later)
  - **Scope Note:** FoxLoader drew high-level architectural concepts (browser-like HTTP headers and HEAD→GET fallback in `core/src/job/http.rs`, stdio MCP tool surface in `core/src/mcp.rs`, magnet/torrent design notes in `core/src/job/torrent.rs`, and post-download archive extraction concepts in `core/src/extract.rs`).
  - **Compliance Note:** Previous documentation erroneously stated that `LICENSE` contained GPL-3.0. All FoxLoader files are intended as independent MIT-licensed implementations; if any verbatim GPL-3.0 source code from an upstream project is ever imported or copied into the repository, that component must either be replaced with an independent implementation or licensed in compliance with GPL-3.0 obligations.

---

## 3. Bundled & Optional Runtime Dependencies (M7 / M8 Verification)

- **`librqbit` v9.1.0** (`https://github.com/ikatson/rqbit`)
  - **License:** Apache License 2.0 (`Apache-2.0`)
  - **Compatibility:** Permissive and compatible with FoxLoader's MIT License.
  - **Usage:** Real BitTorrent protocol engine in `core/src/job/torrent.rs` (magnet/metainfo resolution, selective file downloads, SHA-1 piece integrity verification, pause/resume with fastresume, rate limits, and clean session teardown).
- **Archive Extraction Tools (Host-Provided, Not Bundled)**
  - Windows `bsdtar` (`tar.exe`, BSD-2-Clause) for ZIP, TAR, TAR.GZ/TGZ.
  - Optional host-installed `7z.exe` (7-Zip / NanaZip, LGPL-2.1+ / MIT wrapper) for 7z and RAR/RAR5 archives.
- **Media Stream Muxing (Host-Provided, Optional, Not Bundled)**
  - Optional host-installed `ffmpeg` on `PATH` is invoked externally only when muxing separate DASH video and audio tracks; FoxLoader does not bundle or statically link FFmpeg binaries.
