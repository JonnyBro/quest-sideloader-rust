//! `su` on a rooted headset. Off unless the user turns it on.

use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::{AdbError, Device};

static ALLOWED: AtomicBool = AtomicBool::new(false);
/// Serials where `su` worked; a refusal isn't kept, so allowing it later works.
static FOUND: Mutex<Option<HashSet<String>>> = Mutex::new(None);

pub fn allow_root(allowed: bool) {
	ALLOWED.store(allowed, Ordering::Relaxed);
	if !allowed {
		*FOUND.lock().unwrap_or_else(|e| e.into_inner()) = None;
	}
}

/// Root is turned on in the settings.
pub fn root_allowed() -> bool {
	ALLOWED.load(Ordering::Relaxed)
}

/// `command` run by root, quoted for the device shell. This `su` joins its
/// arguments and runs them as a shell command; it has no `-c`.
pub(crate) fn su(command: &str) -> String {
	format!("su {}", shell_words::quote(command))
}

const RESTRICTIONS: &str = "/data/system/users/0/package-restrictions.xml";
const STAGED: &str = "/data/local/tmp/qsr-restrictions.xml";
/// `PackageManager.COMPONENT_ENABLED_STATE_*`.
const STATE_ENABLED: &str = "1";
const STATE_DISABLED: &str = "2";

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

	/// Drops the cached answer: a restart may have taken root away.
	pub fn forget_root(&self) {
		if let Some(found) = FOUND.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
			found.remove(self.serial());
		}
	}

	/// Whether root is turned on in the settings and `su` works on this headset.
	pub async fn has_root(&self) -> bool {
		if !ALLOWED.load(Ordering::Relaxed) {
			return false;
		}
		if self.root_known() {
			return true;
		}
		match self.shell(&su("id")).await {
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

impl Device {
	/// Some system apps come back on every boot whatever `pm` says; their state
	/// in package-restrictions.xml (and its reserve copy) holds. Takes effect
	/// after a restart. Root only.
	pub(crate) async fn set_enabled_on_boot(
		&self,
		package: &str,
		disabled: bool,
	) -> Result<(), AdbError> {
		let (verb, value) = if disabled {
			("disable", STATE_DISABLED)
		} else {
			("enable", STATE_ENABLED)
		};
		// The system saves the state it holds to the file on its own, about ten
		// seconds after a change; that also works where SELinux keeps root out.
		let out = self.shell(&su(&format!("pm {verb} {package}"))).await?;
		tracing::info!(
			"su pm {verb} {package}: {}",
			[out.stdout.trim(), out.stderr.trim()].join(" ").trim()
		);
		let files = [
			RESTRICTIONS.to_owned(),
			format!("{RESTRICTIONS}.reservecopy"),
		];
		// Some roots can't reach system services at all; then nothing will save it.
		let waits = if out.success() { 8 } else { 1 };
		for _ in 0..waits {
			if self.restrictions_say(&files, package, value).await? {
				return Ok(());
			}
			if waits > 1 {
				tokio::time::sleep(Duration::from_secs(2)).await;
			}
		}
		tracing::info!("the system didn't save {package} as enabled={value}, editing the file");
		// A change made just before (a force-stop, say) has the system save the
		// file from memory about ten seconds later, over the edit; then edit again.
		for _ in 0..3 {
			self.edit_restrictions(&files, package, value).await?;
			tokio::time::sleep(Duration::from_secs(12)).await;
			if self.restrictions_say(&files, package, value).await? {
				return Ok(());
			}
			tracing::info!("the system saved over the edit of {package}, editing again");
		}
		Err(AdbError::Server(format!(
			"{RESTRICTIONS}: {package} is not enabled={value}"
		)))
	}

	async fn edit_restrictions(
		&self,
		files: &[String],
		package: &str,
		value: &str,
	) -> Result<(), AdbError> {
		for file in files {
			let Some((abx, xml)) = self.read_restrictions(file).await? else {
				continue;
			};
			if pkg_enabled(&xml, package).as_deref() == Some(value) {
				continue;
			}
			let edited = set_pkg_enabled(&xml, package, value).ok_or_else(|| {
				AdbError::Protocol(format!("{file} doesn't look like package restrictions"))
			})?;
			if abx {
				self.write_restrictions(file, abx, edited).await?;
			} else {
				let listed = find_pkg(&xml, package).is_some();
				self.sed_restrictions(file, package, value, listed).await?;
			}
		}
		Ok(())
	}

	/// The file may carry fs-verity, which refuses writes but not replacing it;
	/// `sed -i` writes a new file and renames it over the old one.
	async fn sed_restrictions(
		&self,
		file: &str,
		package: &str,
		value: &str,
		listed: bool,
	) -> Result<(), AdbError> {
		let expression = sed_expression(package, value, listed);
		let script = format!(
			"f={f}; b=/data/local/tmp/$(basename \"$f\").qsr-backup; [ -f \"$b\" ] || cp \"$f\" \"$b\"; \
			o=$(stat -c %u:%g \"$f\") && m=$(stat -c %a \"$f\") && c=$(ls -Zd \"$f\" | cut -d ' ' -f 1) && \
			sed -i -e {e} \"$f\" && chown \"$o\" \"$f\" && chmod \"$m\" \"$f\" && \
			{{ chcon \"$c\" \"$f\" || restorecon \"$f\"; }}",
			f = shell_words::quote(file),
			e = shell_words::quote(&expression),
		);
		let out = self.shell(&su(&script)).await?;
		if out.success() {
			Ok(())
		} else {
			Err(AdbError::Server(format!(
				"couldn't edit {file}: {}",
				[out.stderr.trim(), out.stdout.trim()].concat()
			)))
		}
	}

	/// Every file that exists has `package` at `value`; at least one must exist.
	async fn restrictions_say(
		&self,
		files: &[String],
		package: &str,
		value: &str,
	) -> Result<bool, AdbError> {
		let mut found = false;
		for file in files {
			let Some((_, xml)) = self.read_restrictions(file).await? else {
				continue;
			};
			found = true;
			if pkg_enabled(&xml, package).as_deref() != Some(value) {
				return Ok(false);
			}
		}
		if found {
			Ok(true)
		} else {
			Err(AdbError::Server(format!("{RESTRICTIONS} not found")))
		}
	}

	/// `None` when the file is missing; `true` with it when it was binary XML.
	async fn read_restrictions(&self, file: &str) -> Result<Option<(bool, String)>, AdbError> {
		let f = shell_words::quote(file);
		let script = format!(
			"f={f}; t={STAGED}.read; [ -f \"$f\" ] || exit 3; \
			if [ \"$(head -c 3 \"$f\")\" = ABX ]; then echo ABX; abx2xml \"$f\" \"$t\" >/dev/null && cat \"$t\"; \
			else echo XML; cat \"$f\"; fi; r=$?; rm -f \"$t\"; exit $r"
		);
		let out = self.shell(&su(&script)).await?;
		if out.exit_code == Some(3) {
			return Ok(None);
		}
		let (kind, xml) = out.stdout.split_once('\n').unwrap_or_default();
		if !out.success() || !matches!(kind.trim(), "ABX" | "XML") {
			return Err(AdbError::Server(format!(
				"couldn't read {file}: {}",
				[out.stderr.trim(), out.stdout.trim()].concat()
			)));
		}
		Ok(Some((kind.trim() == "ABX", xml.to_owned())))
	}

	async fn write_restrictions(&self, file: &str, abx: bool, xml: String) -> Result<(), AdbError> {
		let local =
			std::env::temp_dir().join(format!("qsr-restrictions-{}.xml", std::process::id()));
		tokio::fs::write(&local, xml)
			.await
			.map_err(|source| AdbError::LocalIo {
				path: local.clone(),
				source,
			})?;
		let pushed = self.push(&local, STAGED, &|_| {}).await;
		let _ = tokio::fs::remove_file(&local).await;
		pushed?;
		let f = shell_words::quote(file);
		let source = if abx {
			format!("{STAGED}.abx")
		} else {
			STAGED.to_owned()
		};
		let convert = if abx {
			format!("xml2abx {STAGED} {source} >/dev/null && chmod 644 {source}")
		} else {
			"true".to_owned()
		};
		// `cat >` keeps the owner, mode and SELinux label of the original.
		let copy = format!("cat {source} > {f}");
		let script = format!(
			"f={f}; b=/data/local/tmp/$(basename \"$f\").qsr-backup; \
			[ -f \"$b\" ] || cp \"$f\" \"$b\"; {convert} && {copy}"
		);
		let mut out = self.shell(&su(&script)).await?;
		// On Quest root may not open the file for writing, yet deleting it and
		// creating a new one works; owner, mode and label are put back by hand.
		if !out.success() {
			tracing::info!("root can't overwrite {file}, replacing it");
			let replace = format!(
				"f={f}; b=/data/local/tmp/$(basename \"$f\").qsr-backup; o=$(stat -c %u:%g \"$f\") && m=$(stat -c %a \"$f\") && \
				c=$(ls -Z \"$f\" | cut -d ' ' -f 1) && rm -f \"$f\" && {{ cp {source} \"$f\" || {{ cp \"$b\" \"$f\"; false; }}; }} && \
				chown \"$o\" \"$f\" && chmod \"$m\" \"$f\" && {{ chcon \"$c\" \"$f\" || restorecon \"$f\"; }}"
			);
			out = self.shell(&su(&replace)).await?;
		}
		let _ = self
			.shell(&su(&format!("rm -f {STAGED} {STAGED}.abx")))
			.await;
		if !out.success() {
			return Err(AdbError::Server(format!(
				"couldn't write {file}: {}",
				[out.stderr.trim(), out.stdout.trim()].concat()
			)));
		}
		Ok(())
	}
}

/// Drops any `enabled` from the package's element and puts the new one first;
/// a package the file lacks is added before the closing tag.
fn sed_expression(package: &str, value: &str, listed: bool) -> String {
	let name = package.replace('.', "\\.");
	if listed {
		format!(
			"/<pkg [^>]*name=\"{name}\"/{{s/ enabled=\"[0-9]*\"//;s/<pkg /<pkg enabled=\"{value}\" /;}}"
		)
	} else {
		format!(
			"s|</package-restrictions>|<pkg name=\"{package}\" enabled=\"{value}\" /></package-restrictions>|"
		)
	}
}

/// The `<pkg ...>` start tag naming `package`, as a byte range.
fn find_pkg(xml: &str, package: &str) -> Option<(usize, usize)> {
	let name = format!(" name=\"{package}\"");
	let mut from = 0;
	while let Some(at) = xml[from..].find("<pkg") {
		let start = from + at;
		let end = start + xml[start..].find('>')?;
		let tag = &xml[start..end];
		let boundary = tag[4..].starts_with(char::is_whitespace);
		if boundary && tag.replace(['\n', '\t', '\r'], " ").contains(&name) {
			return Some((start, end));
		}
		from = end;
	}
	None
}

fn pkg_enabled(xml: &str, package: &str) -> Option<String> {
	let (start, end) = find_pkg(xml, package)?;
	let tag = &xml[start..end];
	let at = tag.find(" enabled=\"")? + " enabled=\"".len();
	Some(tag[at..at + tag[at..].find('"')?].to_owned())
}

/// Sets `enabled` on the package's element, adding one when the file has none.
/// `None` when the text isn't package-restrictions.
fn set_pkg_enabled(xml: &str, package: &str, value: &str) -> Option<String> {
	let close = xml.rfind("</package-restrictions>")?;
	let Some((start, end)) = find_pkg(xml, package) else {
		return Some(format!(
			"{}<pkg name=\"{package}\" enabled=\"{value}\" />\n{}",
			&xml[..close],
			&xml[close..]
		));
	};
	let tag = &xml[start..end];
	let tag = match tag.find(" enabled=\"") {
		Some(at) => {
			let v = at + " enabled=\"".len();
			let v_end = v + tag[v..].find('"')?;
			format!("{}{value}{}", &tag[..v], &tag[v_end..])
		}
		None => format!("<pkg enabled=\"{value}\"{}", &tag[4..]),
	};
	Some(format!("{}{tag}{}", &xml[..start], &xml[end..]))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn quotes_and_maps_paths() {
		assert_eq!(su("id"), "su id");
		assert_eq!(su("tar -cf - ."), "su 'tar -cf - .'");
		assert_eq!(
			root_path("/sdcard/Android/data/com.a"),
			"/data/media/0/Android/data/com.a"
		);
		assert_eq!(root_path("/data/data/com.a"), "/data/data/com.a");
	}

	#[test]
	fn edits_package_restrictions() {
		let xml = "<?xml version='1.0' encoding='utf-8' standalone='yes' ?>\n\
			<package-restrictions>\n\
			<pkg name=\"com.oculus.updater2\" enabled=\"0\" />\n\
			<pkg ceDataInode=\"5\" name=\"com.oculus.updater\" enabledCaller=\"x\" />\n\
			<pkg name=\"com.oculus.appsafety\" enabled=\"1\">\n<disabled-components />\n</pkg>\n\
			</package-restrictions>\n";

		let added = set_pkg_enabled(xml, "com.oculus.updater", "2").unwrap();
		assert_eq!(
			pkg_enabled(&added, "com.oculus.updater").as_deref(),
			Some("2")
		);
		assert_eq!(
			pkg_enabled(&added, "com.oculus.updater2").as_deref(),
			Some("0")
		);
		assert!(added.contains("enabledCaller=\"x\""));

		let changed = set_pkg_enabled(xml, "com.oculus.appsafety", "2").unwrap();
		assert_eq!(
			pkg_enabled(&changed, "com.oculus.appsafety").as_deref(),
			Some("2")
		);
		assert!(changed.contains("<disabled-components />"));

		let inserted = set_pkg_enabled(xml, "com.oculus.store", "2").unwrap();
		assert_eq!(
			pkg_enabled(&inserted, "com.oculus.store").as_deref(),
			Some("2")
		);
		assert!(inserted.trim_end().ends_with("</package-restrictions>"));

		assert_eq!(set_pkg_enabled("garbage", "com.a", "2"), None);
		assert_eq!(
			sed_expression("com.oculus.updater", "2", true),
			r#"/<pkg [^>]*name="com\.oculus\.updater"/{s/ enabled="[0-9]*"//;s/<pkg /<pkg enabled="2" /;}"#
		);
	}
}
