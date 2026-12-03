//! `install.txt` comes from third-party mirrors, so every line is classified first:
//! safe lines run, suspicious ones only once the user approves, blocked ones never.

use rust_i18n::t;
use std::path::{Component, Path, PathBuf};

use super::is_package_name;
use crate::adb::list_files;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
	Install { apk: PathBuf },
	Push { local: PathBuf, remote: String },
	Uninstall { package: String },
	Shell { command: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
	Safe,
	Suspicious(String),
	Blocked(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineKind {
	/// Blank lines, comments and non-adb commands (e.g. `echo`) are not run.
	Ignored(Option<String>),
	Command {
		action: Option<Action>,
		verdict: Verdict,
	},
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptLine {
	pub number: usize,
	pub text: String,
	pub kind: LineKind,
}

impl ScriptLine {
	pub fn verdict(&self) -> Option<&Verdict> {
		match &self.kind {
			LineKind::Command { verdict, .. } => Some(verdict),
			LineKind::Ignored(_) => None,
		}
	}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptAnalysis {
	pub lines: Vec<ScriptLine>,
	pub package: Option<String>,
}

impl ScriptAnalysis {
	pub fn needs_review(&self) -> bool {
		self.lines.iter().any(|l| {
			matches!(
				l.verdict(),
				Some(Verdict::Suspicious(_) | Verdict::Blocked(_))
			)
		})
	}

	/// Suspicious lines are included only when allowed.
	pub fn actions(&self, allow_suspicious: bool) -> Vec<(usize, Action)> {
		self.lines
			.iter()
			.filter_map(|line| match &line.kind {
				LineKind::Command {
					action: Some(action),
					verdict,
				} => {
					let runs = match verdict {
						Verdict::Safe => true,
						Verdict::Suspicious(_) => allow_suspicious,
						Verdict::Blocked(_) => false,
					};
					runs.then(|| (line.number, action.clone()))
				}
				_ => None,
			})
			.collect()
	}
}

/// Apps whose saves the actions can change. Small pushed files are searched for
/// paths too, since patches push a shell script and run it.
pub fn touched_saves<'a>(actions: impl IntoIterator<Item = &'a Action>) -> Vec<String> {
	const MAX_SCRIPT: u64 = 64 * 1024;
	let mut packages = Vec::new();
	for action in actions {
		match action {
			Action::Install { .. } => {}
			Action::Uninstall { package } => add_package(package, &mut packages),
			Action::Shell { command } => find_data_packages(command, &mut packages),
			Action::Push { local, remote } if local.is_dir() => {
				let name = local
					.file_name()
					.map(|n| n.to_string_lossy().into_owned())
					.unwrap_or_default();
				// adb puts the folder inside the target or makes it the target,
				// depending on what the headset has.
				for file in list_files(local).unwrap_or_default() {
					for path in [
						format!("{remote}/{}", file.relative),
						format!("{remote}/{name}/{}", file.relative),
					] {
						find_data_packages(&path, &mut packages);
					}
				}
			}
			Action::Push { local, remote } => {
				let name = local.file_name().unwrap_or_default().to_string_lossy();
				find_data_packages(&format!("{remote}/{name}"), &mut packages);
				if std::fs::metadata(local).is_ok_and(|m| m.len() <= MAX_SCRIPT)
					&& let Ok(bytes) = std::fs::read(local)
				{
					find_data_packages(&String::from_utf8_lossy(&bytes), &mut packages);
				}
			}
		}
	}
	packages
}

fn add_package(package: &str, packages: &mut Vec<String>) {
	if is_package_name(package) && !packages.iter().any(|p| p == package) {
		packages.push(package.to_owned());
	}
}

/// Shared storage ignores case, so `android/data` counts as well.
fn find_data_packages(text: &str, packages: &mut Vec<String>) {
	const DATA: &str = "/android/data/";
	let lower = text.to_ascii_lowercase();
	for (at, _) in lower.match_indices(DATA) {
		let rest = &text[at + DATA.len()..];
		let end = rest
			.find(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '_'))
			.unwrap_or(rest.len());
		add_package(&rest[..end], packages);
	}
}

/// `root` is the release folder; `package` is the game's package name, if known.
pub fn analyze(text: &str, root: &Path, package: Option<&str>) -> ScriptAnalysis {
	let ctx = Context { root, package };
	let lines = text
		.lines()
		.enumerate()
		.map(|(i, raw)| ScriptLine {
			number: i + 1,
			text: raw.trim_end().to_owned(),
			kind: ctx.classify(raw),
		})
		.collect();
	ScriptAnalysis {
		lines,
		package: package.map(str::to_owned),
	}
}

struct Context<'a> {
	root: &'a Path,
	package: Option<&'a str>,
}

fn command(action: Action, verdict: Verdict) -> LineKind {
	LineKind::Command {
		action: Some(action),
		verdict,
	}
}

fn blocked(reason: impl Into<String>) -> LineKind {
	LineKind::Command {
		action: None,
		verdict: Verdict::Blocked(reason.into()),
	}
}

impl Context<'_> {
	fn classify(&self, raw: &str) -> LineKind {
		let line = raw.trim();
		if line.is_empty()
			|| line.starts_with('#')
			|| line.starts_with("::")
			|| starts_with_word(line, "rem")
		{
			return LineKind::Ignored(None);
		}
		// Scripts are usually written on Windows: backslashes are path separators
		// there, while shell-words would treat them as escapes.
		let normalized = line.replace('\\', "/");
		let words = match shell_words::split(&normalized) {
			Ok(words) => words,
			Err(_) => return blocked(t!("scr.unbalanced")),
		};
		let Some((program, args)) = words.split_first() else {
			return LineKind::Ignored(None);
		};
		let program = program.to_ascii_lowercase();
		if program != "adb" && program != "adb.exe" {
			return LineKind::Ignored(Some(t!("scr.not_adb", program = program).into_owned()));
		}
		let args = strip_device_selectors(args);
		let Some((subcommand, rest)) = args.split_first() else {
			return blocked(t!("scr.no_command"));
		};
		match subcommand.as_str() {
			"install" => self.install(rest),
			"push" => self.push(rest),
			"uninstall" => self.uninstall(rest),
			"shell" => self.shell(rest),
			other => blocked(t!("scr.unsupported", command = other)),
		}
	}

	fn install(&self, args: &[String]) -> LineKind {
		const KNOWN_FLAGS: [&str; 4] = ["-r", "-g", "-d", "-t"];
		let (flags, files): (Vec<_>, Vec<_>) = args.iter().partition(|a| a.starts_with('-'));
		let [apk] = files.as_slice() else {
			return blocked(t!("scr.install_one"));
		};
		let apk = match self.local_path(apk) {
			Ok(path) => path,
			Err(reason) => return blocked(reason),
		};
		let action = Action::Install { apk };
		match flags.iter().find(|f| !KNOWN_FLAGS.contains(&f.as_str())) {
			Some(flag) => command(
				action,
				Verdict::Suspicious(t!("scr.install_flag", flag = flag).into_owned()),
			),
			None => command(action, Verdict::Safe),
		}
	}

	fn push(&self, args: &[String]) -> LineKind {
		let [local, remote] = args else {
			return blocked(t!("scr.push_args"));
		};
		let local_path = match self.local_path(local) {
			Ok(path) => path,
			Err(reason) => return blocked(reason),
		};
		let Some(remote_norm) = normalize_remote(remote) else {
			return blocked(t!("scr.dotdot", path = remote));
		};
		let local_name = Path::new(local)
			.file_name()
			.map(|n| n.to_string_lossy().into_owned());
		let action = Action::Push {
			local: local_path,
			remote: remote_norm.clone(),
		};

		let suspicious = |action: Action, reason: String| {
			let mut saves = touched_saves([&action]);
			saves.retain(|p| Some(p.as_str()) != self.package);
			let reason = if saves.is_empty() {
				reason
			} else {
				t!("scr.changes_saves", packages = saves.join(", ")).into_owned()
			};
			command(action, Verdict::Suspicious(reason))
		};

		let Some(package) = self.package else {
			return suspicious(action, t!("scr.no_package_target").into_owned());
		};
		// `adb push com.game /sdcard/Android/obb/` creates obb/com.game itself.
		let into_parent = ["/sdcard/Android/obb", "/sdcard/Android/data"]
			.contains(&remote_norm.as_str())
			&& local_name.as_deref() == Some(package);
		if into_parent || is_game_path(&remote_norm, package) {
			command(action, Verdict::Safe)
		} else {
			suspicious(
				action,
				t!("scr.writes_outside", path = remote_norm).into_owned(),
			)
		}
	}

	fn uninstall(&self, args: &[String]) -> LineKind {
		let packages: Vec<_> = args.iter().filter(|a| !a.starts_with('-')).collect();
		let [package] = packages.as_slice() else {
			return blocked(t!("scr.uninstall_one"));
		};
		self.uninstall_verdict(package)
	}

	fn uninstall_verdict(&self, package: &str) -> LineKind {
		let action = Action::Uninstall {
			package: package.to_owned(),
		};
		if Some(package) == self.package {
			command(
				action,
				Verdict::Suspicious(t!("scr.removes_saves").into_owned()),
			)
		} else {
			command(
				action,
				Verdict::Suspicious(t!("scr.removes_other", package = package).into_owned()),
			)
		}
	}

	fn shell(&self, args: &[String]) -> LineKind {
		if args.is_empty() {
			return blocked(t!("scr.interactive"));
		}
		let command_text = if args.len() == 1 {
			args[0].clone()
		} else {
			shell_words::join(args)
		};
		let action = Action::Shell {
			command: command_text.clone(),
		};
		if command_text.contains(['\n', '\r']) {
			return blocked(t!("scr.multiline"));
		}
		if contains_shell_operators(&command_text) {
			return command(action, Verdict::Suspicious(t!("scr.chains").into_owned()));
		}
		let Ok(words) = shell_words::split(&command_text) else {
			return blocked(t!("scr.unparsable_shell"));
		};
		let verdict = self.shell_verdict(&words);
		if let Verdict::Suspicious(_) = &verdict
			&& let [pm, sub, pkg] = words.as_slice()
			&& pm == "pm"
			&& sub == "uninstall"
		{
			return self.uninstall_verdict(pkg);
		}
		command(action, verdict)
	}

	fn shell_verdict(&self, words: &[String]) -> Verdict {
		let Some((program, args)) = words.split_first() else {
			return Verdict::Suspicious(t!("scr.empty_shell").into_owned());
		};
		let unknown =
			|| Verdict::Suspicious(t!("scr.unknown_shell", program = program).into_owned());
		let package = self.package;
		match program.as_str() {
			"pm" => match args {
				[sub, pkg, _permission] if sub == "grant" => {
					if Some(pkg.as_str()) == package {
						Verdict::Safe
					} else {
						Verdict::Suspicious(t!("scr.permissions_other", package = pkg).into_owned())
					}
				}
				_ => Verdict::Suspicious(t!("scr.pm").into_owned()),
			},
			"mkdir" | "rm" | "mv" | "cp" | "touch" => {
				let paths: Vec<_> = args.iter().filter(|a| !a.starts_with('-')).collect();
				if paths.is_empty() {
					return unknown();
				}
				let Some(package) = package else {
					return Verdict::Suspicious(t!("scr.no_package_paths").into_owned());
				};
				match paths
					.iter()
					.find(|p| !normalize_remote(p).is_some_and(|p| is_game_path(&p, package)))
				{
					None => Verdict::Safe,
					Some(path) if program == "rm" => {
						Verdict::Suspicious(t!("scr.deletes_outside", path = path).into_owned())
					}
					Some(path) => {
						Verdict::Suspicious(t!("scr.touches_outside", path = path).into_owned())
					}
				}
			}
			_ => unknown(),
		}
	}

	/// Resolves a script path against the release folder; nothing outside it may be read.
	fn local_path(&self, path: &str) -> Result<PathBuf, String> {
		let relative = Path::new(path);
		let escapes = relative
			.components()
			.any(|c| !matches!(c, Component::Normal(_) | Component::CurDir));
		if escapes || path.contains(':') {
			return Err(t!("scr.reads_outside", path = path).into_owned());
		}
		Ok(self.root.join(relative))
	}
}

fn starts_with_word(line: &str, word: &str) -> bool {
	line.len() >= word.len()
		&& line[..word.len()].eq_ignore_ascii_case(word)
		&& line[word.len()..]
			.chars()
			.next()
			.is_none_or(char::is_whitespace)
}

/// Drops `-d`, `-e` and `-s <serial>`: commands always go to the selected headset.
fn strip_device_selectors(args: &[String]) -> Vec<String> {
	let mut out = Vec::with_capacity(args.len());
	let mut iter = args.iter();
	while let Some(arg) = iter.next() {
		match arg.as_str() {
			"-d" | "-e" if out.is_empty() => {}
			"-s" if out.is_empty() => {
				iter.next();
			}
			_ => out.push(arg.clone()),
		}
	}
	out
}

fn contains_shell_operators(command: &str) -> bool {
	command.contains([';', '&', '|', '`', '>', '<']) || command.contains("$(")
}

/// Canonical device path: `/storage/emulated/0` and `/mnt/sdcard` become
/// `/sdcard`, duplicate and trailing slashes go away. `None` if it has `..`.
fn normalize_remote(path: &str) -> Option<String> {
	let mut parts = Vec::new();
	for part in path.split('/') {
		match part {
			"" | "." => {}
			".." => return None,
			p => parts.push(p),
		}
	}
	let joined = format!("/{}", parts.join("/"));
	for prefix in [
		"/storage/emulated/0",
		"/storage/self/primary",
		"/mnt/sdcard",
	] {
		if let Some(rest) = joined.strip_prefix(prefix)
			&& (rest.is_empty() || rest.starts_with('/'))
		{
			return Some(format!("/sdcard{rest}"));
		}
	}
	Some(joined)
}

fn is_game_path(path: &str, package: &str) -> bool {
	["obb", "data"].iter().any(|kind| {
		let base = format!("/sdcard/Android/{kind}/{package}");
		path == base || path.starts_with(&format!("{base}/"))
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	const PKG: &str = "com.example.game";

	fn one(line: &str) -> LineKind {
		Context {
			root: Path::new("/rel"),
			package: Some(PKG),
		}
		.classify(line)
	}

	fn verdict(line: &str) -> Verdict {
		match one(line) {
			LineKind::Command { verdict, .. } => verdict,
			other => panic!("{line}: expected a command, got {other:?}"),
		}
	}

	fn is_safe(line: &str) -> bool {
		verdict(line) == Verdict::Safe
	}

	fn is_suspicious(line: &str) -> bool {
		matches!(verdict(line), Verdict::Suspicious(_))
	}

	fn is_blocked(line: &str) -> bool {
		matches!(verdict(line), Verdict::Blocked(_))
	}

	#[test]
	fn ignores_comments_and_other_programs() {
		for line in [
			"",
			"   ",
			"# comment",
			"REM windows comment",
			":: also a comment",
		] {
			assert_eq!(one(line), LineKind::Ignored(None), "{line:?}");
		}
		assert!(matches!(
			one("echo Installing..."),
			LineKind::Ignored(Some(_))
		));
		assert!(
			matches!(one("remount.bat"), LineKind::Ignored(Some(_))),
			"rem must be a whole word"
		);
	}

	#[test]
	fn typical_release_script_is_safe() {
		let text = "adb install -r -g game.apk\n\
			adb shell mkdir -p /sdcard/Android/obb/com.example.game\n\
			adb push com.example.game/main.1.com.example.game.obb /sdcard/Android/obb/com.example.game/\n\
			adb push com.example.game /sdcard/Android/obb/\n\
			adb shell pm grant com.example.game android.permission.RECORD_AUDIO\n";
		let analysis = analyze(text, Path::new("/rel"), Some(PKG));
		assert!(!analysis.needs_review(), "{analysis:#?}");
		let actions = analysis.actions(false);
		assert_eq!(actions.len(), 5);
		assert_eq!(
			actions[0].1,
			Action::Install {
				apk: "/rel/game.apk".into()
			}
		);
		assert_eq!(
			actions[2].1,
			Action::Push {
				local: "/rel/com.example.game/main.1.com.example.game.obb".into(),
				remote: "/sdcard/Android/obb/com.example.game".into(),
			}
		);
	}

	#[test]
	fn windows_paths_and_device_selectors() {
		assert!(is_safe(
			r"adb -d push com.example.game\main.obb /sdcard/Android/obb/com.example.game/main.obb"
		));
		assert!(is_safe("adb -s 1WMHH000 install game.apk"));
		assert!(is_safe(
			"adb push data /storage/emulated/0/Android/data/com.example.game/files"
		));
	}

	#[test]
	fn reading_outside_the_release_is_blocked() {
		assert!(is_blocked(
			"adb push ../../.ssh/id_rsa /sdcard/Android/obb/com.example.game/"
		));
		assert!(is_blocked(
			"adb push /home/user/secret /sdcard/Android/obb/com.example.game/"
		));
		assert!(is_blocked(
			r"adb push C:\Users\me\file /sdcard/Android/obb/com.example.game/"
		));
		assert!(is_blocked("adb install ../other.apk"));
	}

	#[test]
	fn unsupported_commands_are_blocked() {
		for line in [
			"adb reboot",
			"adb tcpip 5555",
			"adb pull /sdcard/DCIM",
			"adb root",
			"adb shell",
			"adb",
		] {
			assert!(is_blocked(line), "{line}");
		}
		assert!(is_blocked("adb shell \"echo hi"));
	}

	#[test]
	fn writes_outside_game_folders_are_suspicious() {
		assert!(is_suspicious("adb push x.txt /sdcard/Download/x.txt"));
		assert!(is_suspicious(
			"adb push other /sdcard/Android/obb/com.other.game"
		));
		assert!(is_suspicious(
			"adb push com.example.game /sdcard/Android/obb/com.example.gamex"
		));
		assert!(is_blocked(
			"adb push x /sdcard/Android/obb/com.example.game/../../DCIM"
		));
	}

	#[test]
	fn shell_commands() {
		assert!(is_safe(
			"adb shell rm -rf /sdcard/Android/obb/com.example.game"
		));
		assert!(is_suspicious("adb shell rm -rf /sdcard/DCIM"));
		assert!(is_suspicious(
			"adb shell \"rm -rf /sdcard/Android/obb/com.example.game; reboot\""
		));
		assert!(is_suspicious(
			"adb shell pm grant com.other.app android.permission.CAMERA"
		));
		assert!(is_suspicious("adb shell settings put global ota_disable 1"));
		assert!(is_suspicious(
			"adb shell setprop debug.oculus.refreshRate 120"
		));
		assert!(is_suspicious("adb shell echo $(cat /data/x)"));
		assert!(is_suspicious("adb shell pm clear com.example.game"));
	}

	#[test]
	fn uninstall_is_always_suspicious_with_a_reason() {
		let own = verdict("adb uninstall com.example.game");
		let other = verdict("adb shell pm uninstall com.other.app");
		assert!(matches!(own, Verdict::Suspicious(r) if r.contains("saves")));
		assert!(matches!(other, Verdict::Suspicious(r) if r.contains("com.other.app")));
	}

	#[test]
	fn unknown_package_makes_pushes_suspicious() {
		let analysis = analyze(
			"adb push x /sdcard/Android/obb/com.example.game/",
			Path::new("/rel"),
			None,
		);
		assert!(analysis.needs_review());
	}

	#[test]
	fn finds_saves_that_patches_change() {
		let dir = tempfile::tempdir().unwrap();
		let files = dir.path().join("android/data/com.a.game/files");
		std::fs::create_dir_all(&files).unwrap();
		std::fs::write(files.join("PlayerData.dat"), b"{}").unwrap();
		std::fs::write(
			dir.path().join("patch.sh"),
			b"sed -i 's/1/3/' /sdcard/Android/data/com.b.game/files/PlayerData.dat\n",
		)
		.unwrap();

		let text = "adb push android /sdcard/\n\
			adb push patch.sh /data/local/tmp/patch.sh\n\
			adb shell rm /sdcard/Android/data/com.c.game/files/x\n\
			adb uninstall com.d.game\n";
		let analysis = analyze(text, dir.path(), None);
		let Some(Verdict::Suspicious(reason)) = analysis.lines[0].verdict() else {
			panic!("{analysis:#?}");
		};
		assert!(reason.contains("com.a.game"), "{reason}");
		let actions = analysis.actions(true);
		assert_eq!(
			touched_saves(actions.iter().map(|(_, a)| a)),
			["com.a.game", "com.b.game", "com.c.game", "com.d.game"]
		);
	}

	#[test]
	fn actions_respect_approval() {
		let text = "adb install game.apk\nadb shell settings put global x 1\nadb reboot\n";
		let analysis = analyze(text, Path::new("/rel"), Some(PKG));
		assert!(analysis.needs_review());
		assert_eq!(analysis.actions(false).len(), 1);
		let approved = analysis.actions(true);
		assert_eq!(approved.len(), 2, "blocked lines never run");
		assert_eq!(approved[1].0, 2);
	}

	#[test]
	fn remote_normalization() {
		assert_eq!(
			normalize_remote("/sdcard//Android/obb/"),
			Some("/sdcard/Android/obb".into())
		);
		assert_eq!(
			normalize_remote("/storage/emulated/0"),
			Some("/sdcard".into())
		);
		assert_eq!(
			normalize_remote("/storage/emulated/01/x"),
			Some("/storage/emulated/01/x".into())
		);
		assert_eq!(normalize_remote("/sdcard/../data"), None);
	}
}
