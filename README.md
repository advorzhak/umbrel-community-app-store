# Advorzhak Umbrel app store

This community store packages Ditto Relay, a self-hosted Nostr relay with full-text search. It uses Ditto Relay 2.5.2 with LMDB storage and Tantivy search.

## Install Ditto Relay

1. Open **App Store** on your Umbrel, then select **Community App Stores** from the **⋯** menu.
2. Add the Git URL for this store repository.
3. Select **Open** next to **Advorzhak** and install **Ditto Relay**.
4. Open **Ditto Relay** and copy the WebSocket URL from the landing page into your Nostr client.

Use `wss://umbrel.local:13131/` or `ws://umbrel.local:13131/`. Both support NIP-42 authentication. Replace `umbrel.local` with your Umbrel hostname. For `wss://`, configure your client to trust the certificate served by Umbrel. [Umbrel HTTPS guide](https://umbrel.com/support/basics/accessing-your-umbrel-over-https)

## Upgrade from the OpenSearch release

The 2.5.2 upgrade starts with a fresh LMDB database and relay key. Back up your existing app data before upgrading if you want to keep your events or relay identity. Moving OpenSearch events requires a separate export and import. The Rust package uses the upstream landing page. The old dashboard and public-relay sync worker belonged to the OpenSearch release.

## Test Ditto Relay Preview

Install **Ditto Relay Preview** from the same store to test on port `13132` with separate storage and a separate relay key. Both WebSocket schemes are available on that port.
