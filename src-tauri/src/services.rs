use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use crate::models::{FrameworkType, ServiceHealth, Site};
use crate::mysql_manager::MysqlManager;
use crate::ssl::SslManager;
use crate::dns::DnsResolverManager;

pub struct ServiceManager {
    nginx_conf_dir: PathBuf,
    ssl: SslManager,
    mysql: MysqlManager,
}

impl ServiceManager {
    pub fn new() -> Self {
        let app_dir = dirs::data_dir()
            .unwrap_or_else(|| PathBuf::from("/Users/ruhulamin/Library/Application Support"))
            .join("Spark");
        
        let nginx_conf_dir = app_dir.join("nginx");
        fs::create_dir_all(&nginx_conf_dir).ok();

        Self {
            nginx_conf_dir,
            ssl: SslManager::new(),
            mysql: MysqlManager::new(),
        }
    }

    pub fn get_service_health(&self) -> ServiceHealth {
        self.get_service_health_with_mysql(self.mysql.check_is_running())
    }

    pub fn get_service_health_with_mysql(&self, mysql_running: bool) -> ServiceHealth {
        let nginx_status = if self.is_nginx_running() { "running" } else { "stopped" };
        let php_status = if self.is_php_fpm_running() { "running" } else { "stopped" };
        let mysql_status = if mysql_running { "running" } else { "stopped" };
        let dns_status = if DnsResolverManager::is_resolver_configured() { "running" } else { "stopped" };

        ServiceHealth {
            nginx: nginx_status.to_string(),
            php: php_status.to_string(),
            mysql: mysql_status.to_string(),
            dns: dns_status.to_string(),
        }
    }

    pub fn is_nginx_running(&self) -> bool {
        let timeout = std::time::Duration::from_millis(50);
        let port80 = std::net::SocketAddr::from(([127, 0, 0, 1], 80));
        let port443 = std::net::SocketAddr::from(([127, 0, 0, 1], 443));
        if std::net::TcpStream::connect_timeout(&port80, timeout).is_ok()
            || std::net::TcpStream::connect_timeout(&port443, timeout).is_ok()
        {
            return true;
        }

        let pgrep = Command::new("pgrep").args(["-x", "nginx"]).output();
        if let Ok(output) = pgrep {
            return output.status.success() && !output.stdout.is_empty();
        }

        false
    }

    pub fn is_php_fpm_running(&self) -> bool {
        let pgrep = Command::new("pgrep").args(["-f", "php.*fpm"]).output();
        if let Ok(output) = pgrep {
            return output.status.success() && !output.stdout.is_empty();
        }
        false
    }

    pub fn nginx_bin() -> &'static str {
        if Path::new("/opt/homebrew/bin/nginx").exists() {
            "/opt/homebrew/bin/nginx"
        } else if Path::new("/usr/local/bin/nginx").exists() {
            "/usr/local/bin/nginx"
        } else {
            "nginx"
        }
    }

    /// Ensures Homebrew's nginx `servers/spark.conf` includes Spark's vhost directory.
    /// Returns true if `spark.conf` was created or updated.
    pub fn ensure_nginx_spark_include(&self) -> bool {
        let prefix = DnsResolverManager::homebrew_prefix();
        let servers_dir = PathBuf::from(format!("{}/etc/nginx/servers", prefix));
        if !servers_dir.exists() && fs::create_dir_all(&servers_dir).is_err() {
            return false;
        }
        let conf_file = servers_dir.join("spark.conf");
        let expected = format!("include \"{}/*.conf\";\n", self.nginx_conf_dir.display());
        let current = fs::read_to_string(&conf_file).unwrap_or_default();
        if current != expected {
            return fs::write(&conf_file, expected).is_ok();
        }
        false
    }

    pub fn sync_vhosts(&self, sites: &[Site], default_php: Option<&str>) -> Result<(), String> {
        let mut changed = self.ensure_nginx_spark_include();

        // Clean up orphaned .conf files from previously deleted sites
        let active_configs: std::collections::HashSet<String> = sites
            .iter()
            .map(|s| format!("{}.conf", s.domain))
            .collect();

        if let Ok(entries) = fs::read_dir(&self.nginx_conf_dir) {
            for entry in entries.flatten() {
                if let Ok(name) = entry.file_name().into_string() {
                    if name.ends_with(".conf") && !active_configs.contains(&name) {
                        if fs::remove_file(entry.path()).is_ok() {
                            changed = true;
                        }
                    }
                }
            }
        }

        for site in sites {
            let (_, site_changed) = self.generate_vhost_config_if_changed(site, default_php)?;
            if site_changed {
                changed = true;
            }
        }

        if changed || !self.is_nginx_running() {
            self.reload_nginx();
        }
        Ok(())
    }

    pub fn generate_vhost_config(&self, site: &Site, default_php: Option<&str>) -> Result<PathBuf, String> {
        let (path, _) = self.generate_vhost_config_if_changed(site, default_php)?;
        Ok(path)
    }

    pub fn generate_vhost_config_if_changed(
        &self,
        site: &Site,
        default_php: Option<&str>,
    ) -> Result<(PathBuf, bool), String> {
        let domain = &site.domain;
        let site_path = Path::new(&site.path);
        let conf_file = self.nginx_conf_dir.join(format!("{}.conf", domain));

        // Preserve existing vhost if external volume/directory is temporarily missing
        if !site_path.exists() && conf_file.exists() {
            return Ok((conf_file, false));
        }

        let is_spa_framework = !site.is_laravel
            && matches!(
                site.framework,
                FrameworkType::React | FrameworkType::Vue | FrameworkType::Svelte | FrameworkType::Static
            );

        // Auto-detect root directory:
        // - Laravel / PHP: prefer public/ if it exists
        // - Standalone SPA/Static: prefer dist/index.html, build/index.html, public/index.html before root
        let root_dir = if site.is_laravel {
            if site_path.join("public").is_dir() {
                site_path.join("public")
            } else {
                site_path.to_path_buf()
            }
        } else if is_spa_framework {
            if site_path.join("dist").join("index.html").exists() {
                site_path.join("dist")
            } else if site_path.join("build").join("index.html").exists() {
                site_path.join("build")
            } else if site_path.join("public").join("index.html").exists() {
                site_path.join("public")
            } else {
                site_path.to_path_buf()
            }
        } else if site_path.join("public").is_dir() {
            site_path.join("public")
        } else {
            site_path.to_path_buf()
        };

        let use_spa_fallback = is_spa_framework && !root_dir.join("index.php").exists();

        let root_str = root_dir.to_string_lossy();
        let cert_path = self.ssl.site_cert_path(domain);
        let key_path = self.ssl.site_key_path(domain);

        // Auto-generate certificate if site is marked secured but cert is missing
        if site.secured && (!cert_path.exists() || !key_path.exists()) {
            let _ = self.ssl.generate_site_certificate(domain);
        }

        let php_ver_str = if site.php_version == "default" {
            default_php.unwrap_or("8.4")
        } else {
            &site.php_version
        };
        let php_version = php_ver_str.replace('.', "");
        let fpm_socket = format!("/tmp/spark-php{}.sock", php_version);
        let legacy_socket = format!("/tmp/localdev-php{}.sock", php_version);

        #[cfg(unix)]
        if !use_spa_fallback && !Path::new(&fpm_socket).exists() && Path::new(&legacy_socket).exists() {
            let _ = std::os::unix::fs::symlink(&legacy_socket, &fpm_socket);
        }

        let conf_content = if use_spa_fallback {
            if site.secured && cert_path.exists() && key_path.exists() {
                format!(
                    r#"# Spark virtual host configuration for {domain} (SPA HTTPS Forced)
server {{
    listen 80;
    server_name {domain} *.{domain};
    return 301 https://$host$request_uri;
}}

server {{
    listen 443 ssl;
    http2 on;
    server_name {domain} *.{domain};
    root "{root_str}";

    ssl_certificate "{cert_path_str}";
    ssl_certificate_key "{key_path_str}";
    ssl_protocols TLSv1.2 TLSv1.3;
    ssl_ciphers HIGH:!aNULL:!MD5;
    ssl_session_cache shared:SparkSSL:10m;
    ssl_session_timeout 10m;

    index index.html index.htm;
    charset utf-8;

    location / {{
        try_files $uri $uri/ /index.html;
    }}

    location = /favicon.ico {{ access_log off; log_not_found off; }}
    location = /robots.txt  {{ access_log off; log_not_found off; }}

    location ~ /\.(?!well-known).* {{
        deny all;
    }}
}}
"#,
                    domain = domain,
                    root_str = root_str,
                    cert_path_str = cert_path.display(),
                    key_path_str = key_path.display()
                )
            } else {
                format!(
                    r#"# Spark virtual host configuration for {domain} (SPA HTTP)
server {{
    listen 80;
    server_name {domain} *.{domain};
    root "{root_str}";

    index index.html index.htm;
    charset utf-8;

    location / {{
        try_files $uri $uri/ /index.html;
    }}

    location = /favicon.ico {{ access_log off; log_not_found off; }}
    location = /robots.txt  {{ access_log off; log_not_found off; }}

    location ~ /\.(?!well-known).* {{
        deny all;
    }}
}}
"#,
                    domain = domain,
                    root_str = root_str
                )
            }
        } else if site.secured && cert_path.exists() && key_path.exists() {
            format!(
                r#"# Spark virtual host configuration for {domain} (HTTPS Forced)
server {{
    listen 80;
    server_name {domain} *.{domain};
    return 301 https://$host$request_uri;
}}

server {{
    listen 443 ssl;
    http2 on;
    server_name {domain} *.{domain};
    root "{root_str}";

    ssl_certificate "{cert_path_str}";
    ssl_certificate_key "{key_path_str}";
    ssl_protocols TLSv1.2 TLSv1.3;
    ssl_ciphers HIGH:!aNULL:!MD5;
    ssl_session_cache shared:SparkSSL:10m;
    ssl_session_timeout 10m;

    index index.php index.html index.htm;
    charset utf-8;

    location / {{
        try_files $uri $uri/ /index.php?$query_string;
    }}

    location = /favicon.ico {{ access_log off; log_not_found off; }}
    location = /robots.txt  {{ access_log off; log_not_found off; }}

    error_page 404 /index.php;

    location ~ \.php$ {{
        fastcgi_pass unix:{fpm_socket};
        fastcgi_index index.php;
        fastcgi_param SCRIPT_FILENAME $realpath_root$fastcgi_script_name;
        include fastcgi_params;
    }}

    location ~ /\.(?!well-known).* {{
        deny all;
    }}
}}
"#,
                domain = domain,
                root_str = root_str,
                cert_path_str = cert_path.display(),
                key_path_str = key_path.display(),
                fpm_socket = fpm_socket
            )
        } else {
            format!(
                r#"# Spark virtual host configuration for {domain} (HTTP)
server {{
    listen 80;
    server_name {domain} *.{domain};
    root "{root_str}";

    index index.php index.html index.htm;
    charset utf-8;

    location / {{
        try_files $uri $uri/ /index.php?$query_string;
    }}

    location = /favicon.ico {{ access_log off; log_not_found off; }}
    location = /robots.txt  {{ access_log off; log_not_found off; }}

    error_page 404 /index.php;

    location ~ \.php$ {{
        fastcgi_pass unix:{fpm_socket};
        fastcgi_index index.php;
        fastcgi_param SCRIPT_FILENAME $realpath_root$fastcgi_script_name;
        include fastcgi_params;
    }}

    location ~ /\.(?!well-known).* {{
        deny all;
    }}
}}
"#,
                domain = domain,
                root_str = root_str,
                fpm_socket = fpm_socket
            )
        };

        if fs::read_to_string(&conf_file).ok().as_deref() == Some(conf_content.as_str()) {
            return Ok((conf_file, false));
        }

        fs::write(&conf_file, conf_content)
            .map_err(|e| format!("Failed to write vhost config: {}", e))?;

        Ok((conf_file, true))
    }

    pub fn remove_vhost_config(&self, domain: &str) {
        let conf_file = self.nginx_conf_dir.join(format!("{}.conf", domain));
        let _ = fs::remove_file(conf_file);
    }

    pub fn ensure_nginx_running(&self) {
        let include_updated = self.ensure_nginx_spark_include();
        if !self.is_nginx_running() {
            let nginx_bin = Self::nginx_bin();
            let _ = Command::new(nginx_bin).output();
            if !self.is_nginx_running() {
                let _ = Command::new("brew").args(["services", "start", "nginx"]).output();
            }
        } else if include_updated {
            self.reload_nginx();
        }
    }

    pub fn reload_nginx(&self) {
        if !self.is_nginx_running() {
            self.ensure_nginx_running();
            return;
        }
        let reloaded = Command::new(Self::nginx_bin())
            .args(["-s", "reload"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !reloaded {
            let _ = Command::new("killall").args(["-HUP", "nginx-arm64"]).output();
        }
    }

    pub fn start_all(&self) -> Result<String, String> {
        let _ = self.mysql.start();
        crate::php_manager::PhpManager::ensure_all_fpm_configured_and_running();
        self.ensure_nginx_running();
        Ok("All background services started".to_string())
    }

    pub fn stop_all(&self) -> Result<String, String> {
        let _ = self.mysql.stop();
        let _ = Command::new(Self::nginx_bin()).args(["-s", "stop"]).output();
        let _ = Command::new("brew").args(["services", "stop", "nginx"]).output();
        Ok("Background services stopped".to_string())
    }

    pub fn restart_all(&self) -> Result<String, String> {
        let _ = self.mysql.restart();
        crate::php_manager::PhpManager::ensure_all_fpm_configured_and_running();
        let _ = Command::new("killall").args(["-USR2", "php-fpm"]).output();
        if self.is_nginx_running() {
            let _ = Command::new(Self::nginx_bin()).args(["-s", "reload"]).output();
        } else {
            self.ensure_nginx_running();
        }
        let _ = Command::new("brew").args(["services", "restart", "nginx"]).output();
        Ok("All background services restarted".to_string())
    }
}
