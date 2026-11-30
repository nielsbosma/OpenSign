# Changelog

All notable changes are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/) and versions follow [Semantic Versioning](https://semver.org/). Database migrations always run forward.

## [Unreleased]

## [0.1.16] - 2026-11-30

### Security

- curve25519-dalek 5.1.0 fixes RUSTSEC-2026-0620 (wrong results from the AVX-512 backend). OpenSign does not build that backend, so it was not affected; the update keeps the dependency check passing.

### Note

- 0.1.15 was tagged but its image was never published, because the dependency check failed. 0.1.16 contains everything in 0.1.15.

## [0.1.15] - 2026-11-29

### Added

- Integrations can pass `senderEmail` with `senderName` when creating or changing a document. The audit trail, the document's Activity and the events in the sealed document then name that person beside the API user, for example "Sent for signing by Anna Berg (anna@example.com) via api@example.com".

### Changed

- Later signers see the signatures of those who signed before them drawn in their signature fields on the document, read-only, not only in the Already Signed list.

## [0.1.14] - 2026-11-27

### Added

- Integrations can name the person a document is sent for, with `senderName` and `senderTitle` when creating or changing it. Invitations and the signing page then read, for example, "Anna Berg (HR Manager) at Acme sent you …".
- The signing page lists who has already signed or approved, with when and how they identified, so a signer sees that the organisation has signed before them.

### Changed

- The verify page speaks the document's language: the link on the evidence pages carries it, and the page switches to it once it recognises the file.
- The evidence pages of a sealed PDF, and the identification under each signature, are in Swedish for Swedish documents. evidence.json stays in English.

### Fixed

- An invitation sent with an API key whose user is named like the organisation no longer reads "Acme at Acme"; it names the organisation once.
- The server builds again: `der` is back on 0.7, which the PDF crate's `cms` 0.2 needs.

### Security

- lettre 0.11.24 fixes several SMTP advisories (STARTTLS reply injection, dot-stuffing, panics on odd server replies), and url 2.5.9 fixes a stack overflow on nested `blob:` URLs.

## [0.1.13] - 2026-11-10

### Added

- The last page of first-run setup says that OpenSign is in beta and asks for feedback through the bug icon at the top of the page.

## [0.1.12] - 2026-11-08

### Fixed

- The bug icon now stays in reach over a dialog that was opened further down a long page. Before, it scrolled away with the page and could not be clicked until the dialog was closed.

## [0.1.11] - 2026-11-08

### Changed

- Report a Bug moved from the user menu to a bug icon in the top corner of the page. It stays clickable while a dialog is open, so a problem inside a dialog can be reported with the dialog in the screenshot.

### Fixed

- The comment box in Report a Bug no longer spills its text field and buttons outside the box when the marked element has a long label.

## [0.1.10] - 2026-11-08

### Changed

- The Check Your Report step of Report a Bug is wider on large screens, with the screenshot beside the text instead of above it.

## [0.1.9] - 2026-11-07

### Added

- Signed-in users can report a bug from the user menu. The report and its screenshot become a public GitHub issue in their own name, after they confirm that nothing private is on screen. Admins can switch this off or send reports to another repository under Settings › Bug Reports.

## [0.1.8] - 2026-11-05

### Added

- **Send Test Message** in Settings, SMS texts a number you enter through the saved provider, so a wrong key or sender shows up before a signer needs a code. When 46elks or Twilio refuses any message, the error now gives the provider's reason, and the server logs it.

## [0.1.7] - 2026-11-05

### Fixed

- When an AI provider refuses a request, the message now says why, for example that a LiteLLM key may not use the chosen model, and the provider's answer is written to the server log. Before, every refusal read "refused the key", and a proxy's reason was not shown or logged anywhere. Key details that LiteLLM includes in its errors are left out.

## [0.1.6] - 2026-11-04

### Fixed

- Setup gets past the email step when the Resend key or sender is set by an environment variable, as the Sliplane Deployer does. Those fields are shown locked and are no longer sent, so the server no longer refuses the save with "apiKey is fixed by an environment variable".

## [0.1.5] - 2026-11-04

### Fixed

- OpenSign starts with a Sliplane managed Postgres. Its connection strings end in `sslrootcert=system`, which the database driver read as a file named `system` ("No such file or directory"). OpenSign now drops that one setting and still verifies the server certificate against the public certificate authorities.

## [0.1.4] - 2026-11-03

### Security

- The spreadsheet reader behind bulk send (calamine) is updated to 0.38, which fixes a crash and a huge memory allocation from a crafted .xls or .xlsb file (RUSTSEC-2026-0436). 0.1.3 was never built as an image because of this advisory; 0.1.4 carries its SMS changes.

## [0.1.3] - 2026-11-03

### Added

- SMS through Twilio with an API key instead of the Auth Token, and with a Messaging Service as the sender.

## [0.1.2] - 2026-11-02

### Fixed

- The Deploy to Sliplane button no longer fails at the converter. Sliplane refuses an image pinned by digest, so `sliplane.yaml` now names the exact Gotenberg version, 8.39.0, the same image as the digest.

## [0.1.1] - 2026-11-02

### Before You Update

A database from 0.1.0 cannot be updated. The migrations were folded into one, and 0.1.1 refuses to start on a database that has migrations it does not know. Start 0.1.1 with an empty database and keep your 0.1.0 install until you have what you need from it. A service that follows `:latest` or `:0.1` gets 0.1.1 at its next deploy, so pin it to `:0.1.0` first.

Production now refuses example and predictable `APP_SECRET` values, so an install using one will not start. Check yours first. If it is one of them, plan a migration before updating: changing it makes existing data unreadable. Installs from the Sliplane Deployer have a generated secret and are not affected.

### Security

A security review of 0.1.0 led to this round of hardening. Update as soon as you can.

- PDFs are parsed in a separate process with memory and time limits, and every parser has limits on what it reads. Spreadsheet import and formula evaluation are bounded as well.
- Signature verification reads the raw update chain of the file, accounts for every byte after a signature, and reports `trusted` separately from intact. Public verification has its own worker limit and answers 503 when busy. The PDF sanitizer is stricter.
- The audit chain only accepts keyed entries. `audit.verify` checks each anchor's time stamp and a keyed copy of the latest anchor in the bucket.
- The assistant only reads on its own. Anything that changes data becomes a proposal the signed-in user confirms, and turning document text off now covers every tool.
- Sign-in: passkey accounts need the passkey after the password, the two-factor requirement also covers file routes, lockouts are per email and address, and password hashing is capped.
- Broker and TIC Identity results are bound to the browser that started them. From a framed signing page, the person also enters a code shown in the identification window. Sealed evidence masks personal numbers and phone numbers.
- Files replaced on a draft or by a signer are destroyed. Legal hold also refuses edits and canceling.

### Added

- Single sign-on with OpenID Connect, for Microsoft Entra ID, Google, Okta and other providers. Accounts are created at first sign-in, never as admins, and admins can keep the only password sign-in. See the [single sign-on](docs/single-sign-on.md) page.

### Fixed

- The Deploy to Sliplane button asks for the image tag the release actually publishes (`0.1.1`, not `v0.1.1`).
- The assistant no longer turns the whole page blank when a message arrives, in browsers where `scrollIntoView` returns a promise.

### Changed

- Creating an API key or approving an MCP client can ask for your password or passkey again. Password and two-factor resets revoke API keys and tell the owner.
- `/api/rpc` requires `Content-Type: application/json` when there is a body, and bodies are limited to 2 MB except on upload-like services.
- Bulk send reads CSV and `.xlsx` only; `.xls` and `.ods` are refused.
- Formulas are limited to 64 operators and chains of 32 fields.
- Sender-defined text patterns are checked by the server when signing, not while typing.
- Deleting a canceled document that someone already signed needs permission to manage all documents.
- Proxy environment variables are ignored for outbound requests.

### Added

- `documents.party_identity` shows how a party identified with the number in full, for anyone who may see all documents, and audits each use.
- Admin settings: **Trusted Timestamp Authorities**, **Trusted Proxies**, a switch for dynamic MCP client registration, an SMS country allowlist and SMS budgets.
- A per-user hourly limit on assistant model calls.

## [0.1.0] - 2026-10-29

The first release: electronic signatures you run yourself, in one Docker image with Postgres and an S3 bucket.

### Running It

- One distroless, non-root image (web app, API, MCP and job worker) at `ghcr.io/nielsbosma/opensign`, configured with Postgres, an S3 bucket, `APP_SECRET` and `APP_URL`. Every other setting lives in Admin settings and can be pinned with `OPENSIGN_<GROUP>_<FIELD>`. Migrations run on every start.
- Deploy to Sliplane with one button (the Sliplane Deployer and `sliplane.yaml`), with `deploy/sliplane.sh` from a terminal, or with `deploy/release.ps1`, which releases and deploys step by step. The Deployer generates `APP_SECRET` and a `SETUP_CODE` and its finish page opens setup with the code already filled in.
- Setup behind a one-time code: the first admin, then email through Resend or SMTP (STARTTLS or TLS, certificates verified) with a test message before anything can be sent.
- Settings → System shows the running version against the latest GitHub release, migrations and the job queue, and tells admins about updates. **Update Now** calls a Sliplane deploy hook or opens the Deployer's update link with the new version; CI can call the deploy hook after each release.
- Documentation at `/docs` on every install, public and searchable, linked from the sidebar, settings pages, the document list and the party dialog.

### Documents and Templates

- Word and PDF uploads (Word converted by Gotenberg on a private network), PDF sanitizing, templates, sharing, reminders and expiry. Deleting a document deletes its files too, unless another document still uses them.
- Field placement by drag and drop: signatures, initials, text, dates, checkboxes, party details, number, dropdown, multi-select, radio groups, phone, date picker, image and in-place file upload. Text fields take a pattern, a length and your own error text; numbers and dates take limits and formats such as `1 234,00 kr` or DD/MM/YYYY. Fields can have defaults and be read-only. Every check runs on the signing page and again on the server.
- Conditional fields and formulas such as `round({Hours} * {Rate} * 1.25, 2)`, parsed by hand and never evaluated as code; the server recomputes formulas and leaves hidden fields off the sealed PDF.
- Text tags in PDF and Word files (`{{Name;role=Tenant;type=signature}}`, DocuSeal's syntax), fillable PDF forms imported as fields with their values, and **Detect Fields**, which suggests fields from lines, underscores and boxes, optionally with the AI model.
- Template versions: every use of a changed template saves a version, so each document names the exact version it came from. History, compare, restore with a note, and replace a file while keeping its fields.
- Folders (nested up to three levels) and an **Archived** tab for documents and templates. Folders never grant access.
- Export filled-in data as Excel, CSV or JSON from the document list, a template, a bulk send or a single document. Personal numbers and file contents are never included, CSV cells are guarded against formula injection, and every export is audited.
- Bulk send: a template to every row of a CSV, Excel or OpenDocument file (up to 1,000 rows), with automatic or AI column matching, row checks before sending, background sending and a progress page. Row data is stored encrypted and dropped once each row is sent.
- Retention rules delete signed, ended and draft documents after set periods (keys destroyed at once, bucket objects removed by a job). Legal holds, with a required reason, keep a document from every rule and from manual deletion.
- Company logo and brand color on signing and verification pages, in emails and on the evidence page of sealed PDFs. PNG or JPEG only, re-encoded on upload and stored encrypted.

### Signing

- Signers, approvers and viewers in order or in parallel; delivery by email, SMS (46elks or Twilio) or link; drawn or typed signatures; decline with a reason.
- Identification by SMS code, Swedish BankID (own agreement or through TIC Identity, no bank agreement needed), Freja eID or an OpenID Connect eID broker such as Idura or Signicat, with personal-number matching. Certificate files upload as they come from the bank, and BankID test mode works with no setup.
- Webcam photo identification: the signer takes a live photo before the Sign button unlocks. It is stored encrypted and sealed into the evidence with its SHA-256. It is not a liveness check.
- Signer attachments (PDF, JPEG or PNG, required or optional), sanitized or re-encoded, stored encrypted and embedded in the sealed PDF.
- In-person signing on the sender's device, with a hand-over screen and the host recorded in the evidence.
- **Sign Myself** for documents only you sign, saved signatures and initials on your account, and public share links with QR codes for documents anyone can fill in and sign after confirming their email address.
- **Preview** shows the real signing page as a chosen party will see it, with nothing audited or sent.
- **Review with Your AI**: a signer can give their own AI assistant a separate, read-only, expiring link to the document. The signing link never goes into an AI.
- Embedded signing, off by default: an `<opensign-signing>` element for the sites an admin lists, with React and Vue wrappers in `packages/`.
- Eleven languages for signers and the whole app: English, Chinese (Simplified), Hindi, Spanish, French, Arabic, Bengali, Portuguese, Russian, Urdu and Swedish, with right-to-left layout for Arabic and Urdu. Each party and each user can have their own.

### Sealed PDFs and Evidence

- Stamped values, evidence pages and a JSON evidence attachment, a PAdES seal over the whole file and an RFC 3161 time stamp.
- Long-term validation: sealed PDFs are PAdES B-LTA, with certificates, OCSP or CRL answers and an archive time stamp in the file, so they validate offline after the certificates expire.
- A public `/verify` page and API that check a sealed PDF without storing it, and reject any later change other than validation data.
- A tamper-evident audit trail: append-only, hash-chained and time-stamped hourly.

### Accounts and Security

- Roles: admin, manager, sender, auditor and viewer. Invites, password reset, TOTP two-factor with recovery codes, and passkeys (Face ID, Touch ID, Windows Hello, a phone or a security key) that count as two-factor.
- Files are encrypted per file with AES-256-GCM before they reach the bucket; keys derive from `APP_SECRET` per purpose. Personal numbers and secrets are stored encrypted, tokens only as a MAC or hash.
- A strict Content Security Policy with no inline script and no external origins, and outbound requests that refuse private addresses and redirects.
- See `SECURITY.md` for the full model.

### APIs and Integrations

- REST with OpenAPI, idempotency keys and API keys with permissions and an IP allowlist, editable after creation (narrowing only, through an API key).
- Drop-in compatible endpoints for Scrive Document API v2 (`/scrive/api/v2`) and DocuSign eSignature v2.1 (`/docusign/restapi/v2.1`).
- API Explorer: every endpoint with its schemas, live requests as yourself or with an API key, and the call as curl, JavaScript or Python.
- Signed webhooks with `document.created`, `document.viewed`, `document.completed` and more, retries, and a 30-day delivery log under Settings → Webhooks with **Resend**.
- An MCP server over OAuth 2.1 (dynamic registration, PKCE, rotating refresh tokens) that can do everything a role allows except credentials: passwords, two-factor, passkeys, creating API keys and the seal key stay in the app.
- Automations through Composio, off by default: connect apps such as Google Drive, Slack, HubSpot or Google Sheets and run a tool when a document event happens.
- An optional AI assistant, pre-send document review and a model picked from the provider's own list, with a monthly token budget. Document text is treated as data, never as instructions.

### Known Limits

- Text stamped into PDFs uses WinAnsi, which covers Latin-1 including the Nordic letters: other scripts, such as names in Chinese or Arabic, print as `?`.
- The evidence page of sealed PDFs is in English only, and server error messages are not translated yet.
- The ten non-English languages have not been reviewed by native speakers.
- BankID through TIC Identity, Freja eID, eID brokers, Composio and the AI providers are built to their documentation but not yet tested against the live services.
