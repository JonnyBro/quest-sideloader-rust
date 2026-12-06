//! The proxy every request goes through: reqwest clients and rclone.

use std::sync::RwLock;

use rust_i18n::t;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProxyKind {
	/// Whatever the environment says (`HTTPS_PROXY` and the like).
	#[default]
	System,
	Http,
	Socks5,
}

#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProxySettings {
	pub kind: ProxyKind,
	pub host: String,
	/// 0 means the scheme's default port.
	pub port: u16,
	#[serde(skip_serializing_if = "String::is_empty")]
	pub username: String,
	#[serde(skip_serializing_if = "String::is_empty")]
	pub password: String,
}

impl std::fmt::Debug for ProxySettings {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("ProxySettings")
			.field("kind", &self.kind)
			.field("host", &self.host)
			.field("port", &self.port)
			.field("username", &self.username)
			.field("password", &(!self.password.is_empty()).then_some("***"))
			.finish()
	}
}

impl ProxySettings {
	pub fn is_default(&self) -> bool {
		self == &Self::default()
	}

	/// `None` for [`ProxyKind::System`]. `remote_dns` picks `socks5h`, which
	/// reqwest needs to resolve names on the proxy; Go's `socks5` always does.
	pub fn url(&self, remote_dns: bool) -> Result<Option<reqwest::Url>, String> {
		let scheme = match self.kind {
			ProxyKind::System => return Ok(None),
			ProxyKind::Http => "http",
			ProxyKind::Socks5 if remote_dns => "socks5h",
			ProxyKind::Socks5 => "socks5",
		};
		let host = self.host.trim();
		if host.is_empty() {
			return Err(t!("proxy.no_host").into_owned());
		}
		let host = if host.contains(':') && !host.starts_with('[') {
			format!("[{host}]")
		} else {
			host.to_owned()
		};
		let port = match self.port {
			0 => String::new(),
			port => format!(":{port}"),
		};
		let invalid = || t!("proxy.bad_host", host = self.host.trim()).into_owned();
		let mut url =
			reqwest::Url::parse(&format!("{scheme}://{host}{port}")).map_err(|_| invalid())?;
		if url.host_str().is_none_or(str::is_empty) || !matches!(url.path(), "" | "/") {
			return Err(invalid());
		}
		if !self.username.is_empty() {
			url.set_username(&self.username).map_err(|()| invalid())?;
			url.set_password(Some(&self.password))
				.map_err(|()| invalid())?;
		}
		Ok(Some(url))
	}

	/// For logs: no credentials.
	pub fn shown(&self) -> String {
		match self.url(false) {
			Ok(Some(mut url)) => {
				let _ = url.set_username("");
				let _ = url.set_password(None);
				url.to_string().trim_end_matches('/').to_owned()
			}
			Ok(None) => "system".into(),
			Err(e) => e,
		}
	}
}

static CURRENT: RwLock<ProxySettings> = RwLock::new(ProxySettings {
	kind: ProxyKind::System,
	host: String::new(),
	port: 0,
	username: String::new(),
	password: String::new(),
});

fn current() -> ProxySettings {
	CURRENT.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Takes effect for requests and rclone runs started afterwards.
pub fn apply(settings: &ProxySettings) {
	let mut current = CURRENT.write().unwrap_or_else(|e| e.into_inner());
	if *current != *settings {
		tracing::info!(proxy = %settings.shown(), "proxy set");
		*current = settings.clone();
	}
}

/// A client builder that goes through the proxy. With an invalid proxy it
/// fails, so requests never go out directly.
pub(crate) fn client_builder() -> Result<reqwest::ClientBuilder, String> {
	let builder = reqwest::Client::builder();
	match current().url(true)? {
		None => Ok(builder),
		Some(url) => {
			let proxy = reqwest::Proxy::all(url).map_err(|e| e.without_url().to_string())?;
			Ok(builder.proxy(proxy))
		}
	}
}

/// rclone (Go) takes `http://` and `socks5://` proxies from the environment.
pub(crate) fn configure_command(command: &mut tokio::process::Command) -> Result<(), String> {
	let Some(url) = current().url(false)? else {
		return Ok(());
	};
	let url = url.as_str().trim_end_matches('/');
	// Removed before setting: env names are case-insensitive on Windows, so
	// removing `https_proxy` afterwards would drop `HTTPS_PROXY` too.
	for name in [
		"https_proxy",
		"http_proxy",
		"NO_PROXY",
		"no_proxy",
		"ALL_PROXY",
		"all_proxy",
	] {
		command.env_remove(name);
	}
	for name in ["HTTPS_PROXY", "HTTP_PROXY"] {
		command.env(name, url);
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	fn proxy(kind: ProxyKind, host: &str, port: u16) -> ProxySettings {
		ProxySettings {
			kind,
			host: host.into(),
			port,
			..ProxySettings::default()
		}
	}

	#[test]
	fn builds_urls() {
		assert_eq!(ProxySettings::default().url(true), Ok(None));
		let url = |p: ProxySettings, remote| p.url(remote).unwrap().unwrap().to_string();
		assert_eq!(
			url(proxy(ProxyKind::Http, "127.0.0.1", 8080), true),
			"http://127.0.0.1:8080/"
		);
		assert_eq!(
			url(proxy(ProxyKind::Socks5, " proxy.lan ", 1080), true),
			"socks5h://proxy.lan:1080"
		);
		assert_eq!(
			url(proxy(ProxyKind::Socks5, "::1", 1080), false),
			"socks5://[::1]:1080"
		);
		let with_auth = ProxySettings {
			username: "me".into(),
			password: "p@ss:word".into(),
			..proxy(ProxyKind::Http, "h", 3128)
		};
		assert_eq!(
			url(with_auth.clone(), true),
			"http://me:p%40ss%3Aword@h:3128/"
		);
		assert_eq!(with_auth.shown(), "http://h:3128");
		assert!(!format!("{with_auth:?}").contains("p@ss"));
	}

	#[test]
	fn rejects_bad_hosts() {
		for host in ["", "  ", "a b", "h/path", "h:99999"] {
			assert!(
				proxy(ProxyKind::Http, host, 0).url(true).is_err(),
				"{host:?} must be refused"
			);
		}
	}
}
