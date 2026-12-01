<div align="center">
  <img src="https://avatars.githubusercontent.com/u/247460033?s=200&v=4" alt="Rigel Server" width="100" height="100"/>

  # Rigel Server

  A lightweight, self-hostable chat server written in Rust, compatible with **Fluxer**, **Spacebar**, and **Discord** clients.

  [![Release](https://img.shields.io/github/v/release/rigelchat/server?style=for-the-badge&logo=github)](https://github.com/rigelchat/server/releases/latest)
  [![License](https://img.shields.io/badge/License-AGPLv3-blue.svg?style=for-the-badge)](LICENSE)
  [![Rust](https://img.shields.io/badge/Rust-000000?style=for-the-badge&logo=rust&logoColor=white)](https://www.rust-lang.org)
</div>

<p align="center">
  <a href="#why-rigel">Why Rigel</a> •
  <a href="#what-you-get">What You Get</a> •
  <a href="#terminal-admin--monitor">Admin Monitor</a> •
  <a href="INSTALL.md">Installation Guide</a> •
  <a href="#license">License</a>
</p>

---

## Why Rigel?

Most self-hosted chat backends ask you to run a stack of containers (a message broker, a cache, workers, and a separate web admin panel) before you can send a single message.

**Rigel Server** keeps it simple: **one compiled Rust binary and one MySQL database.** It is strictly the backend API and real-time Gateway (no built-in web frontend), ready for any compatible **Fluxer**, **Spacebar**, or **Discord** client.

## What You Get

- **Simple to host:** Single executable with automatic database migrations, built-in rate limiting, and native service commands for Linux, macOS, Termux, and Windows.
- **Built for communities:** Servers, role templates, text/announcement/link/forum channels, public & private threads, replies, slowmode, invites, discovery, bans, timeouts, and audit logs.
- **Lean by design:** Direct messages, voice/WebRTC, billing, OAuth2, and web admin panels are intentionally excluded so the server stays small and predictable.

## Terminal Admin & Monitor

Because Rigel stays headless on the web side, administration happens right in your terminal with `rigel-server admin`. You can watch live traffic, gateway sessions, memory footprint, and MySQL latency, moderate communities or users, and update server policies without restarting:

![Rigel Admin Monitor](assets/admin-monitor.png)

## Getting Started

Grab the latest binary from [**GitHub Releases**](https://github.com/rigelchat/server/releases/latest) (or build from source with Rust and MySQL 8.0+), and follow the step-by-step **[Installation & Configuration Guide](INSTALL.md)** covering database setup, `.env`, reverse proxies (Caddy / Nginx), background services, and CLI commands.

## License

Licensed under **AGPL-3.0-only**. See [LICENSE](LICENSE) for the full text.

---

<div align="center">
  <sub>Built with 💙 by the <a href="https://github.com/rigelchat">Rigel Team</a>.</sub>
</div>
