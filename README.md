# Advorzhak Umbrel app store

This community store packages Ditto Relay, a self-hosted Nostr relay with full-text search. It uses Ditto Relay 2.5.3 with LMDB storage and Tantivy search.

## Install Ditto Relay

1. Open **App Store** on your Umbrel, then select **Community App Stores** from the **⋯** menu.
2. Add the Git URL for this store repository.
3. Select **Open** next to **Advorzhak** and install **Ditto Relay**.
4. Connect locally or over Tailscale with `wss://umbrel.local:13131/` or `ws://umbrel.local:13131/` (replace `umbrel.local` with your Umbrel or Tailscale address), or through the built-in Tor onion service using the `ws://<address>.onion/` address shown in the app logs or NIP-11.

For local `wss://`, configure your client to trust the certificate served by Umbrel. [Umbrel HTTPS guide](https://umbrel.com/support/basics/accessing-your-umbrel-over-https)

The relay always runs its built-in Tor onion service, and event sync connects to source relays only through Tor. It makes no direct clearnet outbound connections. The Umbrel app route stays available for local network and Tailscale clients. The landing page shows both addresses with Local Network and Tor tabs and a Copy button. The onion key is stored in the app data directory at `data/tor/hs_ed25519_secret_key`; back it up to keep the same address across reinstalls. Ditto Relay 2.5.3 does not support I2P, so I2P access would need a separate external tunnel.

## Sync public events

1. Open [Sync public events](https://umbrel.local:13131/umbrel-sync) over HTTPS on your local network or Tailscale, or `http://<address>.onion/umbrel-sync` in Tor Browser. Replace `umbrel.local` or `<address>` accordingly.
2. Unlock the dashboard with the app password shown under **Ditto Relay → Settings → Default credentials**.
3. Enter the public `npub` to follow and select **Start sync**. Ditto Relay backfills public posts from the account's NIP-65 write relays, then checks for new events. Enable direct mentions to also follow events that tag the account on its read relays.

For paid or restricted sources, save a member key (`nsec`) under **Relay authentication**. Ditto Relay automatically answers NIP-42 authentication requests from secure (`wss://`) sources on the followed account’s signed relay list, including future additions. The local relay serves imported public events to its readers.

The app encrypts the saved key using Umbrel's per-app seed. In-place updates keep that seed and the sync settings. If you restore the data onto an Umbrel with a different seed, enter the key again.

## Upgrade from the OpenSearch release

The 2.5.2 upgrade starts with a fresh LMDB database and relay key. Back up your existing app data before upgrading if you want to keep your events or relay identity. Moving OpenSearch events requires a separate export and import. Later 2.5.2 packaging updates preserve the LMDB database and relay identity.

The 2.5.3 update preserves the LMDB database, sync settings, and relay identity. Starting with `2.5.3-umbrel.3`, the relay runs a built-in Tor onion service alongside local network/Tailscale access, and sync fetches through Tor. The per-client REQ allowance remains disabled because local and Tailscale clients share the Umbrel gateway address.

## Development checks

This repository uses [Trunk](https://trunk.io) for linting, formatting, and git hooks. After cloning, install the hooks once:

```sh
trunk git-hooks sync
```

Run `trunk check --all` and `trunk fmt --all` before pushing. The pre-commit hook formats files, and the pre-push hook runs Trunk checks.
