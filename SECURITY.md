# Security

## Reporting a vulnerability

Report it privately through GitHub: open the repository's **Security** tab and choose **Report a vulnerability**. Please don't open a public issue or pull request for it.

Include what you found, how to reproduce it, and what an attacker could do with it. We'll reply in the report's thread.

## Scope

- The desktop app (`crates/uplink-app`), the command line and its MCP server (`crates/uplink`), the bridge (`crates/uplink-bridge`, and the TypeScript bridge cloud machines run, `packages/bridge`), the Notetaker (`crates/uplink-notetaker`), and the Room API backend (`packages/backend`).
- The update feed and installers served from uplinkroom.com.

Test only against your own team and machines. Don't access other people's data or disrupt the service.

## Supported versions

Only the latest release on the `latest` update channel gets fixes.

## Public values in the source

Some values in the repo look like keys but are meant to be public, because every installed app already carries them: the Convex deployment URL packaged builds talk to (`UPLINK_BUILT_IN_URL` in `.github/workflows/package-rust.yml`) and the public halves of the update signing keys (`crates/uplink-app/src/desktop/signature.rs`). Reports about these alone aren't vulnerabilities.
