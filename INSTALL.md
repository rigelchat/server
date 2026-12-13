# Installation & Configuration Guide

This guide covers deploying **Rigel Server** from pre-built binaries or source, configuring MySQL and `.env`, placing the server behind a reverse proxy, and managing it as a background service. For an overview of the project, see [README.md](README.md).

## Table of Contents

1. [Prerequisites](#1-prerequisites)
2. [Database Setup](#2-database-setup)
3. [Installing the Server](#3-installing-the-server)
4. [Environment Configuration](#4-environment-configuration)
5. [Reverse Proxy and Rate Limiting](#5-reverse-proxy-and-rate-limiting)
6. [Running as a Background Service](#6-running-as-a-background-service)
7. [Administration and Updates](#7-administration-and-updates)
8. [First-Time Bootstrap](#8-first-time-bootstrap)
9. [CLI & Endpoints Reference](#9-cli--endpoints-reference)

## 1. Prerequisites

- **MySQL** `>= 8.0` (uses MySQL 8.0 `VIRTUAL` generated columns, window functions, and `INFORMATION_SCHEMA` migrations)
- *(From source only)* **Rust** (latest stable, edition 2024)
- *(Recommended for production)* A reverse proxy with TLS termination (**Caddy**, **Nginx**, etc.)

## 2. Database Setup

Create a dedicated `utf8mb4` database and user:

```sql
CREATE DATABASE rigel CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;
CREATE USER 'rigel'@'localhost' IDENTIFIED BY 'strong_database_password';
GRANT ALL PRIVILEGES ON rigel.* TO 'rigel'@'localhost';
FLUSH PRIVILEGES;
```

> Tables, generated columns, indexes, and versioned schema migrations are applied automatically on startup under a MySQL advisory lock.

## 3. Installing the Server

### Option A: Pre-built Binary (Recommended)

1. Download the archive for your OS and architecture from [GitHub Releases](https://github.com/rigelchat/server/releases/latest).
2. Extract it into your deployment directory (for example `/opt/rigel`).
3. Create `.env` from `.env.example` and configure it:
   ```bash
   cp .env.example .env
   ```
4. Start the binary from that directory (`.env` and `./static/` are resolved relative to the working directory; ensure `./static/` is writable for automatic Twemoji SVG downloads):
   ```bash
   # Linux / macOS
   chmod +x rigel-server
   ./rigel-server

   # Windows
   .\rigel-server.exe
   ```

### Option B: Building from Source

```bash
git clone https://github.com/rigelchat/server.git
cd server
cp .env.example .env
# Edit .env, then build and run:
cargo build --release
./target/release/rigel-server
```

## 4. Environment Configuration

Generate a strong `AUTH_SECRET` before starting (the server refuses to start if `AUTH_SECRET` still uses the example placeholder or is shorter than 32 characters).

**Linux / macOS:**
```bash
openssl rand -base64 32
```

**Windows PowerShell:**
```powershell
$b=New-Object byte[] 32;$r=[Security.Cryptography.RandomNumberGenerator]::Create();$r.GetBytes($b);[Convert]::ToBase64String($b);$r.Dispose()
```

### Network & Proxy

| Variable | Required | Default | Description |
| --- | --- | --- | --- |
| `HOST` | No | `127.0.0.1` | Bind address for the HTTP/WebSocket server. Use `0.0.0.0` only if exposed directly or across containers. |
| `PORT` | No | `3000` | TCP port to listen on. |
| `PUBLIC_HTTP_URL` | **Yes** | — | Public HTTP base URL (e.g. `https://chat.example.com`; trailing slashes are trimmed). |
| `PUBLIC_WS_URL` | **Yes** | — | Public WebSocket base URL (e.g. `wss://chat.example.com`; trailing slashes are trimmed). |
| `CORS_ALLOWED_ORIGINS` | No | `*` | Comma-separated allowed origins (e.g. `https://chat.example.com`). Empty or `*` allows all origins; restrict this in production (also enforced on WebSocket `Origin`). |
| `TRUSTED_PROXIES` | No | *(empty)* | Comma-separated reverse proxy IPs or CIDRs (e.g. `127.0.0.1,::1` or `172.16.0.0/12`). Forwarded headers are ignored unless the direct peer matches this list. |
| `RUST_LOG` | No | `info` | Log level filter (`error`, `warn`, `info`, `debug`, `trace`). |

### Database & Storage

| Variable | Required | Default | Description |
| --- | --- | --- | --- |
| `DATABASE_URL` | **Yes** | — | MySQL connection string (`mysql://user:password@host:3306/rigel`). |
| `DB_MAX_CONNECTIONS` | No | `32` | Maximum number of pooled MySQL connections. |
| `MEDIA_DIR` | No | `static/media` | Directory for uploaded media (avatars, banners, icons, emojis, stickers, attachments). Can point outside the working directory (e.g. `/var/lib/rigel-media`). |

### Security

| Variable | Required | Default | Description |
| --- | --- | --- | --- |
| `AUTH_SECRET` | **Yes** | — | Secret key (>= 32 chars) used to sign session tokens (HMAC-SHA256) and internal admin/metrics tokens. Rotating it invalidates all existing sessions; sessions expire after 30 days of inactivity. |

### External Integrations

| Variable | Required | Default | Description |
| --- | --- | --- | --- |
| `KLIPY_API_KEY` | No | *(empty)* | Klipy API key enabling GIF picker endpoints (`/api/gifs/*`), favorite GIF resolution, and Klipy link embeds (also requires `gif.enabled = true` in runtime settings). Leave empty to disable GIF services. |

### Runtime Instance Settings (Database)

Mutable instance policy (login mode, tag style, registration mode, guild creation policy, discovery rules, and branding) is stored in the MySQL `instance_settings` table with built-in defaults (`username` login, open registration, `staff` guild creation, discovery enabled with a 1-member minimum and auto-approve). Settings hot-reload without restarting and can be edited live via `rigel-server admin`.

## 5. Reverse Proxy and Rate Limiting

When deploying behind TLS, set `PUBLIC_HTTP_URL` to `https://...` and `PUBLIC_WS_URL` to `wss://...`, and restrict `CORS_ALLOWED_ORIGINS` to your client origin(s).

Rigel includes built-in in-memory HTTP and WebSocket rate limiting. By default, `TRUSTED_PROXIES` is empty so spoofed `X-Forwarded-For` / `X-Real-IP` headers are ignored. When running behind a reverse proxy, set `TRUSTED_PROXIES` to your proxy IP or subnet (for example `TRUSTED_PROXIES="127.0.0.1,::1"` for a local Nginx/Caddy, or your Docker bridge CIDR). Rigel then reads the **rightmost untrusted IP** from `X-Forwarded-For`.

> Internal endpoints (`/_internal/metrics`, `/_internal/admin/sync`) are restricted to loopback peers (`127.0.0.1` / `::1`) and excluded from CORS. Do not expose them publicly.

### Caddy

```caddyfile
chat.example.com {
    reverse_proxy 127.0.0.1:3000
}
```

### Nginx

```nginx
server {
    listen 443 ssl http2;
    server_name chat.example.com;

    # ssl_certificate / ssl_certificate_key ...

    location / {
        proxy_pass http://127.0.0.1:3000;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;

        # Required for WebSocket (/gateway)
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection "upgrade";
        proxy_read_timeout 86400s;
    }
}
```

## 6. Running as a Background Service

Rigel includes a native OS service manager supporting **Linux (`systemd`)**, **macOS (`launchd`)**, **Android / Termux (`runit`)**, and **Windows (Task Scheduler)**:

```bash
# Register and immediately start a service in the current directory
./rigel-server service install --now

# Target a specific scope or working directory
sudo ./rigel-server service install --system --dir /opt/rigel --now
./rigel-server service install --user --dir ~/rigel --now

# Manage the registered service
./rigel-server service status
./rigel-server service restart
./rigel-server service stop
./rigel-server service uninstall
```

On Linux, system-wide `systemd` units automatically apply sandboxing directives (`NoNewPrivileges=yes`, `PrivateTmp=yes`, `ProtectSystem=strict`, `ProtectHome=read-only`, `ReadWritePaths=<work_dir> [<media_dir>]`). When `MEDIA_DIR` in `.env` (or a `static/media` symlink) points outside `<work_dir>`, `service install`, `service start`, and `service restart` automatically allow-list it in `ReadWritePaths`.

## 7. Administration and Updates

### Admin TUI

Run the interactive terminal dashboard from the server working directory (where `.env` resides):

```bash
./rigel-server admin
```

It provides live metrics, runtime instance settings editing, user/session management, guild moderation, and discovery review, syncing live with the running server over loopback.

### In-Place Updates

```bash
# Check if a newer release is available
./rigel-server update --check

# Download, verify SHA-256 over HTTPS, and replace the binary
./rigel-server update
```

Pass `--prerelease` to include pre-releases or `--force` to reinstall the current version, then restart the server (`./rigel-server service restart`).

## 8. First-Time Bootstrap

1. Start the server and register your first account via your client (or `POST /api/auth/register`).
2. The first non-bot account registered automatically receives the `STAFF` flag, allowing it to create initial communities under the default `staff` guild creation policy.
3. Adjust instance policies, branding, and discovery rules anytime with `./rigel-server admin`.
4. On first boot, Twemoji SVG assets (pinned tag `v15.1.0`) are downloaded automatically in the background into `static/emoji/` and served under `/static/emoji/`.

## 9. CLI & Endpoints Reference

### CLI Commands

| Command | Description |
| --- | --- |
| `rigel-server` | Start the HTTP API and WebSocket Gateway server. |
| `rigel-server admin` | Open the interactive terminal administration TUI. |
| `rigel-server service <action>` | Manage the OS service (`install`, `uninstall`, `start`, `stop`, `restart`, `status`). |
| `rigel-server update` | Check for and install updates from GitHub Releases (`--check`, `--prerelease`, `--force`). |
| `rigel-server -v` / `--version` | Print the server version. |

### Endpoints

By default, Rigel listens on `127.0.0.1:3000`:

| Service | Endpoint |
| --- | --- |
| **REST API** | `http://localhost:3000/api` · `/api/v9` |
| **WebSocket Gateway** | `ws://localhost:3000/gateway` |
| **Client Discovery** | `/.well-known/fluxer` · `/.well-known/spacebar/client` |
| **Static Assets** | `http://localhost:3000/static` |