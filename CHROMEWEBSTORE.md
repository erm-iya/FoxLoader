# Chrome Web Store listing — FoxLoader

Last updated: 2026-12-26 · Draft for review. No store submission has been made as part of this change.

## Store listing

- **Name:** FoxLoader
- **Short description:** Find download links and media on web pages, review files in FoxLoader, and manage browser download interception.
- **Category:** Productivity · **Primary language:** English. Popup languages also include Persian and Kurdish Sorani.
- **Single purpose:** Find and forward downloadable files to the local FoxLoader desktop application.

**Detailed description**

Open the toolbar popup to see likely files from the current page. Search by filename or website, then select Send to review a link in the running Windows application. The list updates as new links appear. The icon count combines detected links and media. You can turn automatic discovery off, exclude sites, or use Grab All Links for a manual selection. Browser download interception has its own switch. The desktop application is required for transfers.

## Graphics and assets

| Item | Status |
|---|---|
| 128×128 store icon | `extension/icons/icon-128.png` |
| 1280×800 or 640×400 screenshots | Needed before submission: link results, search and desktop review using sample links. |
| Promotional images | Optional; none prepared. |

## Permissions justification

| Permission | Type | Purpose |
|---|---|---|
| `downloads` | API | Receive browser download events for the separate interception option. |
| `notifications` | API | Report desktop connection and transfer outcomes. |
| `contextMenus` | API | Offer link and page actions from the context menu. |
| `tabs` | API | Identify the active site for exclusions and target the selected tab. |
| `storage` | API | Keep settings, language, exclusions, port and optional local API key. |
| `activeTab` | API | Existing permission for user-invoked tab actions. Recheck overlap with host access before submission. |
| `nativeMessaging` | API | Existing desktop launch fallback for interception and page grabber. |
| `http://127.0.0.1/*`, `http://localhost/*` | Host | Local application integration on the configured port. Review redundant host entries before submission. |
| `<all_urls>` | Host and content script | The existing script runs on permitted sites to identify media and links, including dynamically loaded files. Automatic link detection only runs on HTTP(S) pages. |

## Privacy and data use

Automatic discovery processes anchors in the current document. The content script retains candidates in memory and reports counts to the extension. The popup requests up to 20 matches at a time. Selecting Send forwards the URL, including its query, and a suggested filename to the local application. The discovery path does not probe file servers or persist the candidate list. The existing manual grabber can send page metadata and multiple links; interception forwards browser download details independently. The desktop application may contact file servers and keep download history. Settings and the optional API key are stored locally. No analytics service was added.

## Privacy policy, distribution and developer information

Before submission: confirm publisher, contact, visibility and regions; publish an accurate privacy policy, review disclosures for browsing activity, site content and authentication information, and verify local communication end to end. Project: <https://github.com/erm-iya/FoxLoader>. Support channel needs confirmation.

## Version history and review notes

| Version | Date | Change | Status |
|---|---|---|---|
| 1.3.0 | 2026-12-26 | Automatic link discovery, per-tab counts, search, manual review and localized controls. No new permissions. | Draft |
| 1.6.0 | 2026-12-28 | Multi-window Send button fix, hash-safe discovery index, DOM XSS hardening (zero `innerHTML` sinks), and version parity with FoxLoader Desktop v1.6.0. | Draft |

Restricted pages and script-only actions may have no results. Automatic link handoff needs a running core. Review the existing interception fallback and desktop data-integrity findings before distribution. Store review history is unknown.
