# Template Hoster

Small Rust template hoster for Charity overlay JSON templates.

## Features

- Discord OAuth2 login (no local passwords)
- Access control per Discord user:
  - **management**: full server access (manage users/access + all templates)
  - **all**: access to all templates
  - **template**: access to one template only (by slug)
- Public template JSON (`/t/<slug>.json`) with `Cache-Control: no-store`
- Draft + published template JSON (`/t/<slug>.draft.json` for draft)
- Versioned image uploads (`/i/<uuid>.<ext>`) served with immutable long cache
- Old owned images are removed when no longer referenced on save/delete
- Web UI for editing template JSON fields and previewing placement on a pannable canvas
- Live collaborative draft updates over WebSocket

## Run

```bash
cd service/template-hoster
cargo run
```

## Environment variables

- `PORT` (default `8080`)
- `DATA_DIR` (default `./data`)
- `BASE_URL` (optional, e.g. `https://templates.example.com`; used for redirects/absolute URLs)
- `DISCORD_CLIENT_ID` (required for Discord login)
- `DISCORD_CLIENT_SECRET` (required for Discord login)
- `DISCORD_REDIRECT_URI` (optional; defaults to `<base>/api/auth/discord/callback`)
- `ADMIN_DISCORD_IDS` (optional comma-separated Discord user IDs that always get management access)

## Access bootstrap

- If `ADMIN_DISCORD_IDS` is set, those Discord users get **management** access on login.
- If there are no users yet, the first successful Discord login becomes **management** (bootstrap).
- After that, management users can grant access to other Discord IDs from the UI.

## Data layout

- `data/users.json` - Discord users + access grants
- `data/sessions.json` - sessions
- `data/templates/<slug>.json` - template metadata + published/draft document
- `data/images/*` - uploaded images
- `data/metrics.json` - template open metrics
