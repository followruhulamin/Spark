# ⚡ Spark v0.1.9 — Missing Folder Detection & One-Click Re-Link

This release adds automatic detection for missing site folders (such as disconnected external SSDs or moved project directories), one-click folder re-linking directly from the site list, and automatic 5-second disk presence refresh.

---

## ✨ What's New in v0.1.9

### 📁 Missing Folder Detection ("Not Found" Tag)
- Automatically detects when a tracked site's directory is missing on disk (e.g., an external SSD is disconnected or a folder was moved).
- Displays an amber **Not Found** badge alongside a dimmed row and disables open/terminal/move actions without breaking or removing the site from Spark.
- Guards directory creation against `/Volumes/` paths so unmounted external drives are never created as ghost folders.
- Supports filtering missing sites by searching `"not found"` or `"missing"`.

### 🔗 One-Click Folder Re-Linking ("Link" Button)
- Adds a compact **Link** button right beside the **Not Found** badge (and a **Link Folder** option in the site menu).
- Lets you pick a new folder location, updates the site path and framework metadata, and automatically reloads Nginx while preserving domain, SSL, PHP version, and favorite settings.

### 🔄 Automatic 5-Second Disk Refresh
- Polls tracked site directory presence every 5 seconds (paused when the window is hidden, and immediately checked on window focus/visibility).
- Reconnecting an external drive or restoring a folder automatically brings sites back to normal and re-syncs Nginx virtual hosts without restarting Spark.

---

## 📦 Downloads & Verification

- **Version**: `v0.1.9`
- **Platform**: macOS 12.0+ (Apple Silicon `arm64` & Intel `x86_64`)
- **Bundle**: `Spark.app`
