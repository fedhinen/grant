# Product

<!-- impeccable:product-schema 1 -->

## Platform

desktop (macOS first; native window built with Rust + GPUI, not a web page)

## Users

One person (the author) who works across many clients' AWS estates and opens consoles and renews CLI sessions several times a day. Creating profiles and connections is occasional; reaching the right account/role fast is constant.

## Product Purpose

Grant organizes cloud access by client, company or project and makes it reusable from the official tools: it writes standard AWS CLI profiles into the effective `~/.aws/config` and opens AWS consoles in Firefox (isolated per access through containers in phase 2). Success means: find the access, act on it (open console, sign in, test, copy CLI name) in one or two moves, and never have to think about where a connection or config section lives.

## Positioning

Local by design: no server, no Grant account, no sync, no telemetry. AWS CLI owns sessions; passwords and MFA stay in the browser. Grant only writes sections it owns in the AWS config and references everything else.

## Operating Context

Daily use on a Mac next to a terminal and Firefox. The person switches between clients all day; the AWS CLI must keep working from the terminal with the profile names Grant publishes.

## Capabilities and Constraints

- Three areas with separate jobs (confirmed 2026-12-18):
  - **Organizations** hold profiles. A profile belongs to exactly one organization or to the built-in **Sin organizar** group, and can be moved between them at any time.
  - **Connections** (IAM Identity Center: name, Start URL, region, `sso-session`) are global. Any profile in any organization can use any connection.
  - The effective **AWS config** has no section of its own (confirmed 2026-12-18). At onboarding and on every launch Grant adopts what it does not own yet: each `sso-session` becomes a reusable connection and each profile lands in **Sin organizar**. Grant marks those sections as its own, so editing or deleting them in Grant changes the file. Ajustes shows the config path and can read it again.
- Profile kinds: Identity Center (SSO), IAM web (console only), AssumeRole (source profile + role), and AWS CLI profiles adopted as they are (access keys, `credential_process`, legacy SSO): Grant can test them, copy their name and use them as a source, but never rewrites their content.
- Forms ask for what identifies the access first (connection → account → role, or account ID → role) and leave naming, region, CLI name and browser to the end with sensible generated defaults.
- Spanish UI copy. AWS commercial partition only. Firefox is the console target; login browser is configurable per profile.

## Brand Commitments

Name: Grant. Spanish product voice: short, direct, no marketing tone. The user explicitly rejects a generic "AI-generated" look; it must feel modern and fluid. Standing preference (2026-12-18): the macOS category standard (System Settings-style sidebar and grouped lists) executed at the craft level of Raycast and Linear: fast, keyboard-first, precise.

## Evidence on Hand

Product plan in `docs/plan-grant.md`, delivery plans in `docs/plans/`. Example org name used in docs: Xaldigital. No screenshots, logos or brand assets beyond the bundled AWS mark idea.

## Product Principles

1. The access is the unit: everything on screen serves reaching and using one profile.
2. Configuration lives where it belongs (connections, AWS config, settings) and never blocks browsing.
3. Ask for the essential first; derive or defer the rest.
4. Never surprise the terminal: what Grant writes is visible and predictable.
