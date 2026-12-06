# Template Hoster

Small Rust template hoster for Charity overlay JSON templates.

## Features

- Mutable user accounts (first-run setup creates admin; admins can create/delete users)
- Public template JSON (`/t/<slug>.json`) with `Cache-Control: no-store`
- Versioned image uploads (`/i/<uuid>.<ext>`) served with immutable long cache
- Old owned images are removed when no longer referenced on save/delete
- Full web UI for editing template JSON fields and previewing placement on a pannable canvas
- Load a target canvas background for preview (e.g. Ludwig `/place`) via page/image URL (proxied server-side to avoid CORS)

## Run

```bash
cd service/template-hoster
cargo run
```

Environment variables:

- `PORT` (default `8080`)
- `DATA_DIR` (default `./data`)
- `BASE_URL` (optional, e.g. `https://templates.example.com`; otherwise inferred from request headers)

## Data layout

- `data/users.json` - users (argon2 password hashes)
- `data/sessions.json` - sessions
- `data/templates/<slug>.json` - template metadata + document
- `data/images/*` - uploaded images
