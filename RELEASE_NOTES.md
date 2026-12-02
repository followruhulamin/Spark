# ⚡ Spark v0.1.7 — Async Performance, Instant Startup & Enhanced Laravel Detection

This release transitions Spark's backend commands to non-blocking async execution, moves system startup checks to a background thread for instant UI launch, and enhances Laravel + frontend stack detection.

---

## 🛠️ What's Changed in v0.1.7

### ⚡ Async Backend & Non-Blocking Startup
- **Async Tauri Commands**: Converted Tauri commands across `commands.rs`, `dependencies.rs`, `mysql_manager.rs`, `php_manager.rs`, `services.rs`, and `ssl.rs` to async using `tokio::task::spawn_blocking` so file and service operations never freeze the UI thread.
- **Instant Window Launch**: Moved startup Root CA trust, DNS resolver/dnsmasq initialization, PHP-FPM/Nginx startup, vhost syncing, and first-run checks to a background thread in `lib.rs` so the app opens immediately.

### 🔍 Improved Laravel & Stack Detection
- **Dual Stack Badges**: Added `is_laravel` project detection (checking `artisan` and `composer.json`) and dual framework badges in `SiteRow.tsx` (e.g., `Laravel` alongside `React`, `Vue`, `Svelte`, or `Livewire`).
- **Linked Site Refresh & Search**: Refreshed framework and Laravel metadata for linked sites outside parked paths, and enabled searching by `laravel` in `SiteList.tsx`.

### 🌐 Local DNS Hardening
- **Isolated `.test` Resolution**: Added `local=/test/` to `dnsmasq.d/spark.conf` in `dns.rs` so `.test` queries never leak to upstream DNS servers.

---

## 📦 Downloads & Verification

- **Version**: `v0.1.7`
- **Platform**: macOS 12.0+ (Apple Silicon `arm64` & Intel `x86_64`)
- **Bundle**: `Spark.app`
