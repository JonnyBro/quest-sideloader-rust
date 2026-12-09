//! `su` from Magisk on a rooted headset. Off unless the user turns it on.

use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::Device;

static ALLOWED: AtomicBool = AtomicBool::new(false);
/// Serials where `su` worked; a refusal isn't kept, so allowing it later works.
static FOUND: Mutex<Option<HashSet<String>>> = Mutex::new(None);
/// Before Magisk 31.1 the first `su` waits for the user to allow Shell on the headset.
const SU_TIMEOUT: Duration = Duration::from_secs(30);

pub fn allow_root(allowed: bool) {
	ALLOWED.store(allowed, Ordering::Relaxed);
	if !allowed {
		*FOUND.lock().unwrap_or_else(|e| e.into_inner()) = None;
	}
}

/// `command` run by root, quoted for the device shell.
pub(crate) fn su(command: &str) -> String {
	format!("su -c {}", shell_words::quote(command))
}

/// Root's view of shared storage: `/sdcard` is a per-app mount that root may
/// not have, `/data/media/0` is the same files.
pub(crate) fn root_path(path: &str) -> String {
	match path.strip_prefix("/sdcard/") {
		Some(rest) => format!("/data/media/0/{rest}"),
		None if path == "/sdcard" => "/data/media/0".to_owned(),
		None => path.to_owned(),
	}
}

impl Device {
	/// `su` already worked on this headset; never runs it.
	pub fn root_known(&self) -> bool {
		ALLOWED.load(Ordering::Relaxed)
			&& FOUND
				.lock()
				.unwrap_or_else(|e| e.into_inner())
				.as_ref()
				.is_some_and(|f| f.contains(self.serial()))
	}

	/// Whether root is turned on in the settings and `su` works on this headset.
	pub async fn has_root(&self) -> bool {
		if !ALLOWED.load(Ordering::Relaxed) {
			return false;
		}
		if self.root_known() {
			return true;
		}
		match self.shell_with_timeout(&su("id"), SU_TIMEOUT).await {
			Ok(out) if out.stdout.contains("uid=0") => {
				tracing::info!(serial = %self.serial(), "root is available");
				FOUND
					.lock()
					.unwrap_or_else(|e| e.into_inner())
					.get_or_insert_with(HashSet::new)
					.insert(self.serial().to_owned());
				true
			}
			Ok(out) => {
				tracing::info!(
					serial = %self.serial(),
					"no root: {}",
					[out.stderr.trim(), out.stdout.trim()].concat()
				);
				false
			}
			Err(e) => {
				tracing::info!(serial = %self.serial(), "no root: {e}");
				false
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn quotes_and_maps_paths() {
		assert_eq!(su("id"), "su -c id");
		assert_eq!(su("tar -cf - ."), "su -c 'tar -cf - .'");
		assert_eq!(
			root_path("/sdcard/Android/data/com.a"),
			"/data/media/0/Android/data/com.a"
		);
		assert_eq!(root_path("/data/data/com.a"), "/data/data/com.a");
	}
}
