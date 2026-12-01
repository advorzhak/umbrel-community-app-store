# Advorzhak Umbrel app store

This community store packages Ditto Relay, a self-hosted Nostr relay with full-text search. The package comes from [Umbrel app submission #6310](https://github.com/getumbrel/umbrel-apps/pull/6310).

## Install Ditto Relay

1. Open **App Store** on your Umbrel, then select **Community App Stores** from the **⋯** menu.
2. Add the Git URL for this store repository.
3. Select **Open** next to **Advorzhak** and install **Ditto Relay**. Allow several minutes for OpenSearch to start on the first launch.
4. Open **Ditto Relay** and copy the WebSocket URL from the dashboard into your Nostr client. Use the password under the app's **Default credentials** to unlock sync and relay settings.

The community package uses port `13131`. If you already run a Ditto Relay package on that port, back up its app data before replacing it. umbrelOS tracks the community package separately under `advorzhak-ditto-relay`.

[Umbrel's community store guide](https://umbrel.com/support/apps/how-to-add-a-community-app-store)

## Test Ditto Relay Preview

Install **Ditto Relay Preview** from the same community store. It runs Ditto Relay 2.5.2 with its own LMDB database and relay key. You can run it alongside the OpenSearch package.

- `ws://umbrel.local:13132/` for a plain WebSocket connection.
- `wss://umbrel.local:13132/` for a TLS connection through Umbrel. Configure your client to trust the certificate served by Umbrel. [Umbrel HTTPS guide](https://umbrel.com/support/basics/accessing-your-umbrel-over-https)

Both addresses accept NIP-42 authentication. Use your configured Umbrel hostname in place of `umbrel.local`. The preview starts with an empty database and includes the upstream landing page. Existing events, sync settings, and the original relay key stay in the OpenSearch package.
