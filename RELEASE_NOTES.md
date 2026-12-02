# ⚡ Spark v0.1.8 — In-App Auto-Updater Signing Fix

This release fixes the in-app auto-updater signature verification error (`"The signature was created with a different key than the one provided"`) by aligning the embedded updater public key with Spark's release signing key and adding pre-flight validation to the release pipeline.

> **Important Upgrade Note for `v0.1.8`–`v0.1.8` Users:**  
> Because `v0.1.8`, `v0.1.8`, and `v0.1.8` were built with a mismatched embedded public key, please download and install **`Spark_v0.1.8.zip`** manually one time. Once installed, all future in-app **Update & Restart** upgrades will verify and apply automatically.

---

## 🛠️ What's Fixed in v0.1.8

### 🔐 In-App Auto-Updater Signature Alignment
- **Aligned Updater Public Key**: Updated `plugins.updater.pubkey` in `src-tauri/tauri.conf.json` to match Spark's Minisign signing key (`B65AF4919D00DE5C`).
- **Pre-Flight Release Guard**: Added an automated check in `release.sh` that verifies `src-tauri/tauri.conf.json` matches `~/.tauri/spark.key.pub` before compiling or publishing any release.

---

## 📦 Downloads & Verification

- **Version**: `v0.1.8`
- **Platform**: macOS 12.0+ (Apple Silicon `arm64` & Intel `x86_64`)
- **Bundle**: `Spark.app`
