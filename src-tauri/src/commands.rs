use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use tauri::{AppHandle, Manager, State};
use crate::config::ConfigStore;
use crate::dependencies::DependencyManager;
use crate::dns::DnsResolverManager;
use crate::models::*;
use crate::mysql_manager::MysqlManager;
use crate::node_manager::NodeManager;
use crate::php_manager::PhpManager;
use crate::scaffolding::ScaffoldingEngine;
use crate::services::ServiceManager;
use crate::ssl::SslManager;

pub struct AppState {
    pub config: ConfigStore,
    pub ssl: SslManager,
    pub mysql: MysqlManager,
    pub services: ServiceManager,
    pub sites: Mutex<Vec<Site>>,
    pub settings: Mutex<AppSettings>,
}

#[derive(serde::Serialize)]
pub struct FullAppState {
    pub settings: AppSettings,
    pub sites: Vec<Site>,
    pub php_versions: Vec<PhpVersionInfo>,
    pub node_versions: Vec<NodeVersionInfo>,
    pub mysql_status: MysqlStatus,
    pub service_health: ServiceHealth,
    pub package_managers: PackageManagersState,
}

#[derive(serde::Serialize)]
pub struct SitesStatusUpdate {
    pub sites: Vec<Site>,
    pub changed: bool,
}

#[tauri::command]
pub fn get_app_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

#[tauri::command]
pub async fn get_app_state(app: AppHandle) -> Result<FullAppState, String> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let settings = state.settings.lock().map_err(|e| e.to_string())?.clone();
        let mut sites = state.sites.lock().map_err(|e| e.to_string())?.clone();

        let mut presence_updates: HashMap<(String, String), bool> = HashMap::new();
        let mut any_presence_changed = false;
        for site in &mut sites {
            let exists = Path::new(&site.path).is_dir();
            presence_updates.insert((site.id.clone(), site.path.clone()), exists);
            if site.exists_on_disk != exists {
                site.exists_on_disk = exists;
                any_presence_changed = true;
            }
        }
        if any_presence_changed {
            if let Ok(mut guard) = state.sites.lock() {
                for s in guard.iter_mut() {
                    if let Some(&exists) = presence_updates.get(&(s.id.clone(), s.path.clone())) {
                        s.exists_on_disk = exists;
                    }
                }
            }
        }

        let (php_versions, node_versions, mysql_status, package_managers) = std::thread::scope(|s| {
            let t_php = s.spawn(PhpManager::get_available_versions);
            let t_node = s.spawn(NodeManager::get_available_versions);
            let t_mysql = s.spawn(|| state.mysql.get_status());
            let t_pkg = s.spawn(NodeManager::get_package_managers_state);

            (
                t_php.join().unwrap(),
                t_node.join().unwrap(),
                t_mysql.join().unwrap(),
                t_pkg.join().unwrap(),
            )
        });

        let service_health = state.services.get_service_health_with_mysql(mysql_status.running);

        Ok(FullAppState {
            settings,
            sites,
            php_versions,
            node_versions,
            mysql_status,
            service_health,
            package_managers,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn save_settings(new_settings: AppSettings, state: State<'_, AppState>) -> Result<AppSettings, String> {
    let mut settings = state.settings.lock().map_err(|e| e.to_string())?;
    *settings = new_settings.clone();
    let sites = state.sites.lock().map_err(|e| e.to_string())?;
    state.config.save(&settings, &sites)?;
    Ok(new_settings)
}

#[tauri::command]
pub async fn scan_project_paths(app: AppHandle) -> Result<Vec<Site>, String> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let (settings_snapshot, sites_snapshot) = {
            let settings = state.settings.lock().map_err(|e| e.to_string())?;
            let sites = state.sites.lock().map_err(|e| e.to_string())?;
            (settings.clone(), sites.clone())
        };

        let scanned = state.config.scan_project_paths(
            &settings_snapshot.project_paths,
            &sites_snapshot,
            &state.ssl,
        );

        {
            let mut sites = state.sites.lock().map_err(|e| e.to_string())?;
            *sites = scanned.clone();
        }
        state.config.save(&settings_snapshot, &scanned)?;
        let _ = state.services.sync_vhosts(&scanned, Some(&settings_snapshot.active_php_version));
        Ok(scanned)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn create_site(
    app_handle: AppHandle,
    params: CreateAppParams,
    state: State<'_, AppState>,
) -> Result<Site, String> {
    let default_root = {
        let settings = state.settings.lock().map_err(|e| e.to_string())?;
        let first_path = settings.project_paths.first().cloned().unwrap_or_else(|| "~/Spark".to_string());
        if first_path.starts_with("~/") {
            let p = dirs::home_dir().unwrap_or_default().join(&first_path[2..]);
            let _ = std::fs::create_dir_all(&p);
            p
        } else {
            let p = PathBuf::from(first_path);
            let _ = std::fs::create_dir_all(&p);
            p
        }
    };

    let target_root = match params.target_dir.as_ref() {
        Some(dir) => PathBuf::from(dir),
        None => default_root,
    };

    let new_site = ScaffoldingEngine::create_app(app_handle.clone(), params, target_root).await?;

    let site_for_vhost = new_site.clone();
    let app_for_vhost = app_handle.clone();
    tokio::task::spawn_blocking(move || {
        let state = app_for_vhost.state::<AppState>();
        let active_php = {
            let settings = state.settings.lock().map_err(|e| e.to_string())?;
            let mut sites = state.sites.lock().map_err(|e| e.to_string())?;
            sites.retain(|s| s.path != site_for_vhost.path);
            sites.insert(0, site_for_vhost.clone());
            state.config.save(&settings, &sites)?;
            settings.active_php_version.clone()
        };
        state.services.ensure_nginx_spark_include();
        let _ = state.services.generate_vhost_config(&site_for_vhost, Some(&active_php));
        state.services.reload_nginx();
        Ok::<(), String>(())
    })
    .await
    .map_err(|e| e.to_string())??;

    Ok(new_site)
}

#[tauri::command]
pub async fn link_site(path: String, custom_domain: Option<String>, app: AppHandle) -> Result<Site, String> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let p = PathBuf::from(&path);
        if !p.is_dir() {
            return Err("Directory does not exist".to_string());
        }

        let folder_name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
        let raw_domain = custom_domain
            .filter(|d| !d.trim().is_empty())
            .unwrap_or_else(|| {
                let clean = folder_name.trim().to_lowercase().replace(' ', "-");
                if clean.ends_with(".test") {
                    clean
                } else {
                    format!("{}.test", clean)
                }
            });

        let domain = if !raw_domain.ends_with(".test") {
            format!("{}.test", raw_domain.trim())
        } else {
            raw_domain.trim().to_string()
        };

        let is_secured = state.ssl.is_site_secured(&domain);
        let framework = ConfigStore::detect_framework(&p);
        let is_laravel = ConfigStore::is_laravel_project(&p);

        let new_site = Site {
            id: format!("site_{}", folder_name.to_lowercase().replace(' ', "-")),
            name: folder_name,
            domain,
            path: path.clone(),
            php_version: "default".to_string(),
            secured: is_secured,
            favorite: false,
            framework,
            is_laravel,
            exists_on_disk: true,
            created_at: chrono::Utc::now().to_rfc3339(),
        };

        let active_php = {
            let settings = state.settings.lock().map_err(|e| e.to_string())?;
            let mut sites = state.sites.lock().map_err(|e| e.to_string())?;
            sites.retain(|s| s.path != path);
            sites.insert(0, new_site.clone());
            state.config.save(&settings, &sites)?;
            settings.active_php_version.clone()
        };

        state.services.ensure_nginx_spark_include();
        let _ = state.services.generate_vhost_config(&new_site, Some(&active_php));
        state.services.reload_nginx();

        Ok(new_site)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn unlink_site(id: String, app: AppHandle) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let removed_site = {
            let settings = state.settings.lock().map_err(|e| e.to_string())?;
            let mut sites = state.sites.lock().map_err(|e| e.to_string())?;

            if let Some(site) = sites.iter().find(|s| s.id == id).cloned() {
                sites.retain(|s| s.id != id);
                state.config.save(&settings, &sites)?;
                site
            } else {
                return Err("Site not found".to_string());
            }
        };

        state.ssl.remove_site_certificate(&removed_site.domain);
        state.services.remove_vhost_config(&removed_site.domain);
        state.services.reload_nginx();
        Ok(format!("Unlinked site '{}'", removed_site.name))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn delete_site(id: String, app: AppHandle) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let site = {
            let settings = state.settings.lock().map_err(|e| e.to_string())?;
            let mut sites = state.sites.lock().map_err(|e| e.to_string())?;

            let site = sites.iter().find(|s| s.id == id).cloned()
                .ok_or_else(|| "Site not found".to_string())?;

            let p = PathBuf::from(&site.path);
            let canonical_target = p.canonicalize().unwrap_or_else(|_| p.clone());
            if let Some(home) = dirs::home_dir() {
                let canonical_home = home.canonicalize().unwrap_or(home);
                if canonical_target == canonical_home {
                    return Err(format!("Cannot delete user home directory: {}", site.path));
                }
            }

            if canonical_target.parent().is_none() || canonical_target == PathBuf::from("/") {
                return Err(format!("Cannot delete root filesystem directory: {}", site.path));
            }

            // Remove from tracked sites and persist configuration
            sites.retain(|s| s.id != id);
            state.config.save(&settings, &sites)?;
            site
        };

        // Clean up certificates and virtual host configuration
        state.ssl.remove_site_certificate(&site.domain);
        state.services.remove_vhost_config(&site.domain);
        state.services.reload_nginx();

        // Completely delete the folder from disk
        let p = PathBuf::from(&site.path);
        if p.exists() {
            if let Err(e) = std::fs::remove_dir_all(&p) {
                let rm_res = Command::new("rm").args(["-rf", &site.path]).output();
                match rm_res {
                    Ok(out) if out.status.success() => {},
                    _ => return Err(format!("Site unlinked from Spark, but failed to delete folder '{}': {}", site.path, e)),
                }
            }
        }

        Ok(format!("Deleted site '{}' and removed folder '{}'", site.name, site.path))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn move_site(id: String, new_destination: String, app: AppHandle) -> Result<Site, String> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let (site, active_php) = {
            let settings = state.settings.lock().map_err(|e| e.to_string())?;
            let sites = state.sites.lock().map_err(|e| e.to_string())?;
            let site = sites.iter().find(|s| s.id == id).cloned()
                .ok_or_else(|| "Site not found".to_string())?;
            (site, settings.active_php_version.clone())
        };

        let old_path = PathBuf::from(&site.path);
        if !old_path.exists() {
            return Err(format!("Current site directory does not exist: {}", site.path));
        }

        let folder_name = old_path.file_name()
            .ok_or_else(|| "Invalid source folder name".to_string())?;

        let target_input = PathBuf::from(&new_destination);

        let target_path = if target_input.exists() && target_input.is_dir() {
            if target_input.file_name() == Some(folder_name) {
                target_input
            } else {
                target_input.join(folder_name)
            }
        } else {
            target_input
        };

        if target_path == old_path {
            return Err("Destination is identical to the current site path".to_string());
        }

        if target_path.exists() {
            return Err(format!("Destination folder already exists: {}", target_path.display()));
        }

        if target_path.starts_with(&old_path) {
            return Err("Cannot move a folder into a subdirectory of itself".to_string());
        }

        if let Some(home) = dirs::home_dir() {
            if old_path.canonicalize().unwrap_or_else(|_| old_path.clone()) == home.canonicalize().unwrap_or(home) {
                return Err("Cannot move the user home directory".to_string());
            }
        }

        if let Some(parent) = target_path.parent() {
            if !parent.exists() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create parent destination directory: {}", e))?;
            }
        }

        if let Err(rename_err) = std::fs::rename(&old_path, &target_path) {
            let ditto_res = Command::new("ditto")
                .args([old_path.as_os_str(), target_path.as_os_str()])
                .output();

            match ditto_res {
                Ok(out) if out.status.success() => {
                    let _ = std::fs::remove_dir_all(&old_path)
                        .or_else(|_| Command::new("rm").args(["-rf", &old_path.to_string_lossy()]).output().map(|_| ()));
                }
                Ok(out) => {
                    let err_msg = String::from_utf8_lossy(&out.stderr);
                    return Err(format!("Failed to move site directory: {}", if err_msg.is_empty() { rename_err.to_string() } else { err_msg.to_string() }));
                }
                Err(e) => {
                    return Err(format!("Failed to copy site to new destination: {}", e));
                }
            }
        }

        let mut site_updated = site.clone();
        site_updated.path = target_path.to_string_lossy().to_string();
        site_updated.exists_on_disk = target_path.is_dir();

        {
            let settings = state.settings.lock().map_err(|e| e.to_string())?;
            let mut sites = state.sites.lock().map_err(|e| e.to_string())?;
            if let Some(s) = sites.iter_mut().find(|s| s.id == id) {
                *s = site_updated.clone();
            }
            state.config.save(&settings, &sites)?;
        }

        let _ = state.services.generate_vhost_config(&site_updated, Some(&active_php));
        state.services.reload_nginx();

        Ok(site_updated)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn toggle_favorite(id: String, state: State<'_, AppState>) -> Result<bool, String> {
    let settings = state.settings.lock().map_err(|e| e.to_string())?;
    let mut sites = state.sites.lock().map_err(|e| e.to_string())?;

    if let Some(site) = sites.iter_mut().find(|s| s.id == id) {
        site.favorite = !site.favorite;
        let new_val = site.favorite;
        state.config.save(&settings, &sites)?;
        Ok(new_val)
    } else {
        Err("Site not found".to_string())
    }
}

#[tauri::command]
pub async fn toggle_https(id: String, app: AppHandle) -> Result<bool, String> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let (mut site_clone, active_php) = {
            let settings = state.settings.lock().map_err(|e| e.to_string())?;
            let sites = state.sites.lock().map_err(|e| e.to_string())?;
            let site = sites.iter().find(|s| s.id == id).cloned()
                .ok_or_else(|| "Site not found".to_string())?;
            (site, settings.active_php_version.clone())
        };

        if !site_clone.secured {
            state.ssl.generate_site_certificate(&site_clone.domain)?;
            site_clone.secured = true;
        } else {
            state.ssl.remove_site_certificate(&site_clone.domain);
            site_clone.secured = false;
        }

        let is_secured = site_clone.secured;
        {
            let settings = state.settings.lock().map_err(|e| e.to_string())?;
            let mut sites = state.sites.lock().map_err(|e| e.to_string())?;
            if let Some(s) = sites.iter_mut().find(|s| s.id == id) {
                s.secured = is_secured;
            }
            state.config.save(&settings, &sites)?;
        }

        let _ = state.services.generate_vhost_config(&site_clone, Some(&active_php));
        state.services.reload_nginx();
        Ok(is_secured)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn set_site_php_version(id: String, version: String, app: AppHandle) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let (site_clone, active_php) = {
            let settings = state.settings.lock().map_err(|e| e.to_string())?;
            let mut sites = state.sites.lock().map_err(|e| e.to_string())?;
            let site = sites.iter_mut().find(|s| s.id == id)
                .ok_or_else(|| "Site not found".to_string())?;
            site.php_version = version.clone();
            let site_clone = site.clone();
            state.config.save(&settings, &sites)?;
            (site_clone, settings.active_php_version.clone())
        };

        let _ = state.services.generate_vhost_config(&site_clone, Some(&active_php));
        state.services.reload_nginx();
        Ok(version)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn open_in_browser(url: String) -> Result<(), String> {
    Command::new("open")
        .arg(&url)
        .spawn()
        .map_err(|e| format!("Failed to open URL in browser: {}", e))?;
    Ok(())
}

#[tauri::command]
pub async fn open_in_ide(path: String, ide: Option<String>, app: AppHandle) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let target_ide = match ide {
            Some(i) => i.to_lowercase(),
            None => {
                let settings = state.settings.lock().map_err(|e| e.to_string())?;
                match settings.default_ide {
                    SupportedIde::Antigravity => "antigravity".to_string(),
                    SupportedIde::Vscode => "code".to_string(),
                    SupportedIde::Cursor => "cursor".to_string(),
                    SupportedIde::Zed => "zed".to_string(),
                }
            }
        };

        if target_ide == "antigravity" || target_ide == "agy" {
            if let Ok(s) = Command::new("open").args(["-a", "Antigravity IDE", &path]).status() {
                if s.success() {
                    return Ok("Opened in Antigravity IDE".to_string());
                }
            }
            if let Ok(s) = Command::new("open").args(["-a", "Antigravity", &path]).status() {
                if s.success() {
                    return Ok("Opened in Antigravity".to_string());
                }
            }
        }

        let app_name = match target_ide.as_str() {
            "antigravity" | "agy" => "Antigravity IDE",
            "vscode" | "code" => "Visual Studio Code",
            "cursor" => "Cursor",
            "zed" => "Zed",
            _ => "Antigravity IDE",
        };

        let status = Command::new("open")
            .args(["-a", app_name, &path])
            .status();

        match status {
            Ok(s) if s.success() => Ok(format!("Opened in {}", app_name)),
            _ => {
                let _ = Command::new("open").arg(&path).status();
                Ok("Opened folder".to_string())
            }
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn open_in_terminal(path: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let apps = ["Ghostty", "iTerm", "Terminal"];
        for app in apps {
            if let Ok(st) = Command::new("open").args(["-a", app, &path]).status() {
                if st.success() {
                    return Ok(());
                }
            }
        }
        let _ = Command::new("open").args(["-a", "Terminal", &path]).status();
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn get_php_versions() -> Result<Vec<PhpVersionInfo>, String> {
    tokio::task::spawn_blocking(PhpManager::get_available_versions)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn set_active_php_version(version: String, app: AppHandle) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let result = PhpManager::set_active_version(&version)?;
        let sites_snapshot = {
            let mut settings = state.settings.lock().map_err(|e| e.to_string())?;
            settings.active_php_version = version.clone();
            let sites = state.sites.lock().map_err(|e| e.to_string())?;
            state.config.save(&settings, &sites)?;
            sites.clone()
        };
        let _ = state.services.sync_vhosts(&sites_snapshot, Some(&version));
        Ok(result)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn get_php_ini(version: String) -> PhpIniSettings {
    PhpManager::get_ini_settings(&version)
}

#[tauri::command]
pub fn update_php_ini(version: String, settings: PhpIniSettings) -> Result<String, String> {
    PhpManager::update_ini_settings(&version, &settings)
}

#[tauri::command]
pub async fn check_php_patch_updates(version: String) -> Result<String, String> {
    PhpManager::check_patch_updates(&version).await
}

#[tauri::command]
pub async fn install_php_version(version: String) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        PhpManager::install_version(&version)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn uninstall_php_version(version: String, state: State<'_, AppState>) -> Result<String, String> {
    let ver = version.clone();
    let res = tokio::task::spawn_blocking(move || {
        PhpManager::uninstall_version(&ver)
    })
    .await
    .map_err(|e| e.to_string())??;

    if let Ok(mut settings) = state.settings.lock() {
        if settings.active_php_version.starts_with(&version) {
            let available = PhpManager::get_available_versions();
            if let Some(other) = available.iter().find(|v| v.is_installed && !v.version.starts_with(&version)) {
                settings.active_php_version = other.version.clone();
                let _ = PhpManager::set_active_version(&other.version);
            }
        }
    }
    Ok(res)
}

#[tauri::command]
pub async fn get_node_versions() -> Result<Vec<NodeVersionInfo>, String> {
    tokio::task::spawn_blocking(NodeManager::get_available_versions)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn set_active_node_version(version: String, app: AppHandle) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        {
            let mut settings = state.settings.lock().map_err(|e| e.to_string())?;
            settings.active_node_version = version.clone();
            let sites = state.sites.lock().map_err(|e| e.to_string())?;
            state.config.save(&settings, &sites)?;
        }
        let _ = NodeManager::set_active_version(&version);
        Ok(format!("Active Node.js set to {}", version))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn install_node_version(version: String) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        NodeManager::install_version(&version)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn uninstall_node_version(version: String, state: State<'_, AppState>) -> Result<String, String> {
    let ver = version.clone();
    let res = tokio::task::spawn_blocking(move || {
        NodeManager::uninstall_version(&ver)
    })
    .await
    .map_err(|e| e.to_string())??;

    if let Ok(mut settings) = state.settings.lock() {
        if settings.active_node_version.contains(&version) {
            let available = NodeManager::get_available_versions();
            if let Some(other) = available.iter().find(|v| v.is_installed && !v.version.contains(&version)) {
                settings.active_node_version = other.version.clone();
                let _ = NodeManager::set_active_version(&other.version);
            }
        }
    }
    Ok(res)
}

#[tauri::command]
pub fn get_package_managers() -> PackageManagersState {
    NodeManager::get_package_managers_state()
}

#[tauri::command]
pub fn toggle_package_manager(manager: String, enable: bool) -> Result<String, String> {
    NodeManager::toggle_package_manager(&manager, enable)
}

#[tauri::command]
pub async fn get_mysql_status(app: AppHandle) -> Result<MysqlStatus, String> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        state.mysql.get_status()
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn start_mysql(state: State<'_, AppState>) -> Result<String, String> {
    state.mysql.start()
}

#[tauri::command]
pub fn stop_mysql(state: State<'_, AppState>) -> Result<String, String> {
    state.mysql.stop()
}

#[tauri::command]
pub fn restart_mysql(state: State<'_, AppState>) -> Result<String, String> {
    state.mysql.restart()
}

#[tauri::command]
pub async fn list_databases(app: AppHandle) -> Result<Vec<DatabaseInfo>, String> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        state.mysql.list_databases()
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn create_database(name: String, collation: String, state: State<'_, AppState>) -> Result<String, String> {
    state.mysql.create_database(&name, &collation)
}

#[tauri::command]
pub fn drop_database(name: String, state: State<'_, AppState>) -> Result<String, String> {
    state.mysql.drop_database(&name)
}

#[tauri::command]
pub fn open_database_client(database: Option<String>, state: State<'_, AppState>) -> Result<String, String> {
    state.mysql.open_client(database.as_deref())
}

#[tauri::command]
pub async fn setup_root_ca(app: AppHandle) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let res = state.ssl.trust_root_ca_in_keychain()?;
        let mut settings = state.settings.lock().map_err(|e| e.to_string())?;
        settings.root_ca_installed = true;
        let settings_snapshot = settings.clone();
        drop(settings);
        let sites = state.sites.lock().map_err(|e| e.to_string())?;
        state.config.save(&settings_snapshot, &sites)?;
        Ok(res)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn setup_dns_resolver(app: AppHandle) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let res = DnsResolverManager::configure_resolver()?;
        let mut settings = state.settings.lock().map_err(|e| e.to_string())?;
        settings.dns_resolver_configured = true;
        let settings_snapshot = settings.clone();
        drop(settings);
        let sites = state.sites.lock().map_err(|e| e.to_string())?;
        state.config.save(&settings_snapshot, &sites)?;
        Ok(res)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn get_service_health(app: AppHandle) -> Result<ServiceHealth, String> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        state.services.get_service_health()
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn start_all_services(app: AppHandle) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        state.services.start_all()
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn stop_all_services(app: AppHandle) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        state.services.stop_all()
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn relink_site(id: String, new_path: String, app: AppHandle) -> Result<Site, String> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let p = PathBuf::from(&new_path);
        if !p.is_dir() {
            return Err("Selected directory does not exist".to_string());
        }

        let framework = ConfigStore::detect_framework(&p);
        let is_laravel = ConfigStore::is_laravel_project(&p);

        let (updated_site, active_php) = {
            let settings = state.settings.lock().map_err(|e| e.to_string())?;
            let mut sites = state.sites.lock().map_err(|e| e.to_string())?;

            if let Some(other) = sites.iter().find(|s| s.id != id && s.path == new_path) {
                return Err(format!(
                    "This folder is already linked to '{}'",
                    other.domain
                ));
            }

            let site = sites
                .iter_mut()
                .find(|s| s.id == id)
                .ok_or_else(|| "Site not found".to_string())?;

            site.path = new_path;
            site.framework = framework;
            site.is_laravel = is_laravel;
            site.exists_on_disk = true;
            site.secured = state.ssl.is_site_secured(&site.domain);

            let updated_site = site.clone();
            let active_php = settings.active_php_version.clone();
            state.config.save(&settings, &sites)?;
            (updated_site, active_php)
        };

        state.services.ensure_nginx_spark_include();
        let _ = state
            .services
            .generate_vhost_config(&updated_site, Some(&active_php));
        state.services.reload_nginx();

        Ok(updated_site)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn check_sites_status(app: AppHandle) -> Result<SitesStatusUpdate, String> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let sites_snapshot = {
            let sites = state.sites.lock().map_err(|e| e.to_string())?;
            sites.clone()
        };

        if sites_snapshot.is_empty() {
            return Ok(SitesStatusUpdate {
                sites: Vec::new(),
                changed: false,
            });
        }

        let mut probes: HashMap<(String, String), (bool, Option<(FrameworkType, bool, bool)>)> =
            HashMap::with_capacity(sites_snapshot.len());

        for site in &sites_snapshot {
            let p = Path::new(&site.path);
            let exists = p.is_dir();
            let metadata = if exists {
                Some((
                    ConfigStore::detect_framework(p),
                    ConfigStore::is_laravel_project(p),
                    state.ssl.is_site_secured(&site.domain),
                ))
            } else {
                None
            };
            probes.insert((site.id.clone(), site.path.clone()), (exists, metadata));
        }

        let mut changed = false;
        let mut metadata_changed = false;
        let mut became_available = false;

        let updated_sites = {
            let mut sites = state.sites.lock().map_err(|e| e.to_string())?;
            for site in sites.iter_mut() {
                if let Some((exists, metadata)) = probes.get(&(site.id.clone(), site.path.clone()))
                {
                    if !site.exists_on_disk && *exists {
                        became_available = true;
                    }
                    if site.exists_on_disk != *exists {
                        site.exists_on_disk = *exists;
                        changed = true;
                    }
                    if let Some((framework, is_laravel, secured)) = metadata {
                        if site.framework != *framework
                            || site.is_laravel != *is_laravel
                            || site.secured != *secured
                        {
                            site.framework = framework.clone();
                            site.is_laravel = *is_laravel;
                            site.secured = *secured;
                            changed = true;
                            metadata_changed = true;
                        }
                    }
                }
            }
            sites.clone()
        };

        if metadata_changed || became_available {
            let settings_snapshot = state.settings.lock().map_err(|e| e.to_string())?.clone();
            if metadata_changed {
                let _ = state.config.save(&settings_snapshot, &updated_sites);
            }
            if became_available {
                let _ = state
                    .services
                    .sync_vhosts(&updated_sites, Some(&settings_snapshot.active_php_version));
            }
        }

        Ok(SitesStatusUpdate {
            sites: updated_sites,
            changed,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn pick_folder(title: Option<String>) -> Result<Option<String>, String> {
    let dialog_title =
        title.unwrap_or_else(|| "Select PHP / Laravel Project Directory".to_string());
    let result = tokio::task::spawn_blocking(move || {
        rfd::FileDialog::new()
            .set_title(&dialog_title)
            .pick_folder()
            .map(|p| p.to_string_lossy().to_string())
    })
    .await
    .map_err(|e| e.to_string())?;

    Ok(result)
}

#[tauri::command]
pub async fn restart_all_services(app: AppHandle) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        state.services.restart_all()
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn get_dependencies() -> Result<Vec<DependencyItem>, String> {
    tokio::task::spawn_blocking(DependencyManager::check_dependencies)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn install_dependency(id: String, app: AppHandle) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        DependencyManager::install_dependency(&id, Some(&app))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn uninstall_dependency(id: String, app: AppHandle) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        DependencyManager::uninstall_dependency(&id, Some(&app))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn install_all_missing_dependencies(app: AppHandle) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        DependencyManager::install_all_missing(Some(&app))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn is_first_run_needed(app: AppHandle) -> Result<bool, String> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let settings = state.settings.lock().map(|s| s.clone()).unwrap_or_default();
        if !settings.initial_setup_completed {
            return true;
        }
        if !state.ssl.is_ca_trusted_in_system() {
            return true;
        }
        if !DnsResolverManager::is_resolver_configured() {
            return true;
        }
        DependencyManager::is_first_run_needed()
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn run_initial_setup(
    enable_passwordless_sudo: bool,
    default_ide: Option<String>,
    app: AppHandle,
) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        // Step 1: Ensure project directory ~/Spark exists
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/Users/ruhulamin"));
        let spark_dir = home.join("Spark");
        let _ = std::fs::create_dir_all(&spark_dir);
        DependencyManager::emit_log(Some(&app), "dir", format!("Verified projects directory at {}", spark_dir.display()), false, true);

        // Step 2: Ensure Root CA and trust it
        DependencyManager::emit_log(Some(&app), "root_ca", "Generating and trusting Spark SSL Root CA in Keychain...".to_string(), false, false);
        state.ssl.ensure_root_ca()?;
        let ca_res = state.ssl.trust_root_ca_in_keychain()?;
        DependencyManager::emit_log(Some(&app), "root_ca", ca_res, false, true);

        // Step 3: Configure DNS Resolver
        DependencyManager::emit_log(Some(&app), "dns", "Configuring macOS /etc/resolver/test route...".to_string(), false, false);
        let dns_res = DnsResolverManager::configure_resolver()?;
        DependencyManager::emit_log(Some(&app), "dns", dns_res, false, true);

        // Step 4: Passwordless sudo (if requested)
        if enable_passwordless_sudo {
            DependencyManager::emit_log(Some(&app), "sudo", "Configuring passwordless administrator access...".to_string(), false, false);
            match crate::privilege::PrivilegeManager::enable_passwordless_sudo() {
                Ok(msg) => DependencyManager::emit_log(Some(&app), "sudo", msg, false, true),
                Err(err) => DependencyManager::emit_log(Some(&app), "sudo", format!("Optional authorization note: {}", err), false, false),
            }
        }

        // Step 5: Check and install any missing essential dependencies (nginx, dnsmasq, etc.)
        let deps = DependencyManager::check_dependencies();
        let missing: Vec<_> = deps.into_iter().filter(|d| d.is_required && !d.is_installed).collect();
        for dep in missing {
            if dep.id != "root_ca" && dep.id != "dns_resolver" {
                let _ = DependencyManager::install_dependency(&dep.id, Some(&app));
            }
        }

        // Step 6: Configure and restart services
        DependencyManager::emit_log(Some(&app), "services", "Configuring Spark Nginx virtual hosts, PHP-FPM & Dnsmasq...".to_string(), false, false);
        state.services.ensure_nginx_spark_include();

        if let Err(err) = DnsResolverManager::ensure_dnsmasq_configured_and_running() {
            DependencyManager::emit_log(Some(&app), "services", format!("Dnsmasq note: {}", err), false, false);
        }

        crate::php_manager::PhpManager::ensure_all_fpm_configured_and_running();
        let _ = Command::new("brew").args(["services", "restart", "nginx"]).output();
        state.services.ensure_nginx_running();

        let current_sites = state.sites.lock().map(|s| s.clone()).unwrap_or_default();
        let active_php = state.settings.lock().map(|s| s.active_php_version.clone()).unwrap_or_else(|_| "8.4".to_string());
        let _ = state.services.sync_vhosts(&current_sites, Some(&active_php));

        DependencyManager::emit_log(Some(&app), "services", "Background daemons active and ready".to_string(), false, true);

        // Step 7: Update and save settings
        if let Ok(mut settings) = state.settings.lock() {
            settings.initial_setup_completed = true;
            settings.root_ca_installed = state.ssl.is_ca_trusted_in_system();
            settings.dns_resolver_configured = DnsResolverManager::is_resolver_configured();
            settings.passwordless_sudo = crate::privilege::PrivilegeManager::is_passwordless_sudo_configured();
            if let Some(ide_str) = default_ide {
                match ide_str.to_lowercase().as_str() {
                    "antigravity" => settings.default_ide = SupportedIde::Antigravity,
                    "cursor" => settings.default_ide = SupportedIde::Cursor,
                    "vscode" => settings.default_ide = SupportedIde::Vscode,
                    "zed" => settings.default_ide = SupportedIde::Zed,
                    _ => {}
                }
            }
            if let Ok(sites) = state.sites.lock() {
                let _ = state.config.save(&settings, &sites);
            }
        }

        DependencyManager::emit_log(Some(&app), "complete", "Spark initial setup completed successfully!".to_string(), false, true);
        Ok("Initial setup completed successfully".to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn auto_configure_routing(app: AppHandle) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let mut messages = Vec::new();

        // 1. Root CA
        match state.ssl.trust_root_ca_in_keychain() {
            Ok(m) => messages.push(format!("Root CA: {}", m)),
            Err(e) => return Err(format!("Root CA setup failed: {}", e)),
        }

        // 2. DNS Resolver
        match DnsResolverManager::configure_resolver() {
            Ok(m) => messages.push(format!("DNS Resolver: {}", m)),
            Err(e) => return Err(format!("DNS setup failed: {}", e)),
        }

        // Update settings
        let ca_trusted = state.ssl.is_ca_trusted_in_system();
        let dns_configured = DnsResolverManager::is_resolver_configured();
        if let Ok(mut settings) = state.settings.lock() {
            settings.root_ca_installed = ca_trusted;
            settings.dns_resolver_configured = dns_configured;
            let settings_snapshot = settings.clone();
            drop(settings);
            if let Ok(sites) = state.sites.lock() {
                let _ = state.config.save(&settings_snapshot, &sites);
            }
        }

        Ok(messages.join(" | "))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn check_passwordless_sudo() -> bool {
    crate::privilege::PrivilegeManager::is_passwordless_sudo_configured()
}

#[tauri::command]
pub async fn enable_passwordless_sudo(app: AppHandle) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let res = crate::privilege::PrivilegeManager::enable_passwordless_sudo()?;
        let mut settings = state.settings.lock().map_err(|e| e.to_string())?;
        settings.passwordless_sudo = true;
        let settings_snapshot = settings.clone();
        drop(settings);
        let sites = state.sites.lock().map_err(|e| e.to_string())?;
        let _ = state.config.save(&settings_snapshot, &sites);
        Ok(res)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn disable_passwordless_sudo(app: AppHandle) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let res = crate::privilege::PrivilegeManager::disable_passwordless_sudo()?;
        let mut settings = state.settings.lock().map_err(|e| e.to_string())?;
        settings.passwordless_sudo = false;
        let settings_snapshot = settings.clone();
        drop(settings);
        let sites = state.sites.lock().map_err(|e| e.to_string())?;
        let _ = state.config.save(&settings_snapshot, &sites);
        Ok(res)
    })
    .await
    .map_err(|e| e.to_string())?
}
