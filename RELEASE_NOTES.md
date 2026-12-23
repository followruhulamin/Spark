# ⚡ Spark v0.1.10 — Standalone React App Support & Updater Fix

This release adds standalone **React App (Vite + TypeScript)** scaffolding and SPA virtual host serving, along with UI polish and a macOS updater tarball fix.

---

## ✨ What's New in v0.1.10

### ⚛️ Standalone React App Support (Vite + TypeScript)
- Added a **React App** (`Vite + TS`) option to the **Framework & Starter Kit** selector in the Create App card (3×2 grid with clarified Laravel starter kit labels).
- Automatically scaffolds a Vite + React + TypeScript project (`npx create-vite@latest --template react-ts --no-immediate --no-interactive`), runs `npm install`, builds `dist/`, and configures local HTTPS certificates.
- Streams real-time `stdout` and `stderr` output concurrently into the Scaffolding Engine terminal modal.

### 🌐 SPA Virtual Host Support
- Nginx virtual hosts for standalone React, Vue, Svelte, and Static apps automatically detect `dist/index.html`, `build/index.html`, or `public/index.html` (avoiding Vite's asset-only `public/` directory).
- Generates clean SPA fallback routing (`try_files $uri $uri/ /index.html;`) without PHP-FPM FastCGI configuration.

### 🛠️ UI & Updater Polish
- Displays the `Atom` icon for standalone React apps and hides **Change PHP Version** for non-PHP/non-Laravel sites.
- Ensures pre-stream scaffolding errors appear clearly in `ScaffoldProgressModal`, and wraps long updater error messages cleanly in `UpdateModal`.
- Strips macOS AppleDouble (`._*`) extended-attribute metadata entries from `.app.tar.gz` updater bundles in `release.sh` with Python `tarfile` verification.

---

## 📦 Downloads & Verification

- **Version**: `v0.1.10`
- **Platform**: macOS 12.0+ (Apple Silicon `arm64` & Intel `x86_64`)
- **Bundle**: `Spark.app`
