# Third-Party Notices & License Attributions

This project, **FoxLoader (Ermiya Download Manager)**, incorporates concepts, architectural patterns, and capabilities inspired by and adapted from open-source software under their respective licenses.

---

## 1. Mister Download Manager (MDM)
- **Author:** Ahmed Nefzaoui
- **Repository:** https://github.com/anefzaoui/misterdownloadmanager
- **License:** GNU General Public License v3.0 or later (GPL-3.0-or-later)

### Components Adapted and Inspired by Mister Download Manager:
1. **Browser-Like Header & TLS Emulation (`core/src/job/http.rs`):**
   - Emulation of modern Chromium headers (`sec-ch-ua`, `sec-ch-ua-mobile`, `sec-ch-ua-platform`, `sec-fetch-*`, and realistic `Accept` / `Accept-Language` headers) to bypass Cloudflare and CDN bot-detection mechanisms.
   - Robust fallback from `HEAD` requests to `GET Range: bytes=0-0` when origin servers refuse `HEAD` probes with HTTP 403 / 405.
2. **Model Context Protocol (MCP) Integration (`core/src/mcp/`):**
   - AI assistant stdio bridge enabling tools for listing, adding, pausing, and resuming downloads from LLMs (Claude, Cursor, Antigravity, VS Code).
3. **BitTorrent Architecture & Magnet Link Ingestion (`core/src/job/torrent.rs`):**
   - Architecture for background BitTorrent session handling and magnet URL parsing utilizing `librqbit`.
4. **Post-Download Auto-Extraction (`core/src/extract/`):**
   - Automatic archive extraction logic for finished `.zip` downloads.

---

## 2. License Terms (GNU General Public License v3.0)

FoxLoader adheres to the terms of the GNU General Public License v3.0. A complete copy of the GPL-3.0 license is provided in the `LICENSE` file at the root of this repository.
