use super::*;

#[derive(Debug)]
pub enum Command {
	SaveSettings(Settings),
	/// Read the details and per-app storage the headset tab shows.
	RefreshHeadset(String),
	/// Answered with [`Event::Leftovers`].
	FindLeftovers(String),
	/// Empty the caches of every app, then refresh the details.
	ClearCaches(String),
	/// Delete the OBB and data folders of uninstalled apps, then look again.
	RemoveLeftovers {
		serial: String,
		packages: Vec<String>,
	},
	LaunchApp {
		serial: String,
		package: String,
	},
	StopApp {
		serial: String,
		package: String,
	},
	Uninstall {
		serial: String,
		app: AppInfo,
		back_up: bool,
		remove_obb: bool,
	},
	BackUpSaves {
		serial: String,
		app: AppInfo,
	},
	/// One task backs up every app in turn; apps with nothing to save are skipped.
	BackUpAll {
		serial: String,
		apps: Vec<AppInfo>,
	},
	RestoreBackup {
		serial: String,
		backup: crate::saves::Backup,
		/// The backed-up app, or another one such as its renamed copy.
		package: String,
	},
	DeleteBackup(crate::saves::Backup),
	ListBackups,
	/// Answered with [`Event::AppUpdate`] when GitHub has a newer release.
	CheckAppUpdate,
	/// Downloads and checks the update package of `release`, swapping files in
	/// where it can; answered with [`Event::AppUpdateReady`].
	DownloadAppUpdate(crate::app_update::AppRelease),
	/// Answered with [`Event::Downloads`].
	ListDownloads,
	/// Or what an unfinished download of it left.
	DeleteDownload {
		name: String,
		incomplete: bool,
	},
	/// After a signature mismatch: back up saves, uninstall, install again, restore.
	ReinstallKeepingSaves {
		serial: String,
		app: AppInfo,
		source: PathBuf,
		/// Delete `source` once the new build is installed; see
		/// [`SignatureConflict::remove_after`](task::SignatureConflict).
		remove_source: bool,
		streaming: bool,
	},
	RetryWithoutStreaming {
		serial: String,
		source: PathBuf,
		remove_source: bool,
	},
	Reboot {
		serial: String,
		mode: crate::adb::RebootMode,
	},
	EnableWireless(String),
	Screenshot(String),
	/// Answered with [`Event::DirListing`].
	ListDir {
		serial: String,
		path: String,
	},
	PullFiles {
		serial: String,
		paths: Vec<String>,
		dest: PathBuf,
	},
	/// Logs, clocks and, with root, crash reports into a new folder in `dest`.
	SaveDiagnostics {
		serial: String,
		dest: PathBuf,
	},
	PushFiles {
		serial: String,
		local: Vec<PathBuf>,
		dir: String,
	},
	/// Then lists `dir` again.
	MakeDir {
		serial: String,
		dir: String,
		name: String,
	},
	/// Then lists `dir` again.
	RenameFile {
		serial: String,
		dir: String,
		from: String,
		to: String,
	},
	PasteFiles {
		serial: String,
		paths: Vec<String>,
		dir: String,
		copy: bool,
	},
	/// Then lists `dir` again.
	DeleteFiles {
		serial: String,
		paths: Vec<String>,
		dir: String,
	},
	MirrorScreen {
		serial: String,
		eye: crate::scrcpy::Eye,
	},
	/// So the headset shows up in the computer's file manager.
	SetMtp {
		serial: String,
		enabled: bool,
	},
	SetAppSafety {
		serial: String,
		enabled: bool,
	},
	SetTweak {
		serial: String,
		tweak: crate::adb::Tweak,
		value: String,
	},
	SetBlocked {
		serial: String,
		what: crate::adb::Blockable,
		blocked: bool,
	},
	/// The headset must be in sideload mode.
	InstallFirmware {
		serial: String,
		path: PathBuf,
	},
	SetProximity {
		serial: String,
		enabled: bool,
	},
	/// Answered with [`Event::SaveFiles`].
	ListSaveFiles {
		serial: String,
		package: String,
	},
	/// Any file, through root where the shell can't; answered with [`Event::TextFile`].
	ReadTextFile {
		serial: String,
		path: String,
	},
	/// Answered with [`Event::TextFileWritten`].
	WriteTextFile {
		serial: String,
		path: String,
		text: String,
	},
	/// Answered with [`Event::TextFile`].
	ReadSaveFile {
		serial: String,
		package: String,
		path: String,
	},
	/// Backs the app up before its first edit this run, then writes `path`.
	WriteSaveFile {
		serial: String,
		app: AppInfo,
		path: String,
		text: String,
	},
	/// Root only; put back on connect after the headset restarts. The apps go
	/// one at a time, since they share one firewall chain.
	SetOffline {
		serial: String,
		packages: Vec<String>,
		offline: bool,
	},
	RefreshDevice(String),
	/// Answered with [`Event::AppLabels`]; only new app versions are read.
	ReadAppLabels(String),
	/// `host` or `host:port`.
	ConnectWireless(String),
	/// Answered with [`Event::MdnsServices`].
	DiscoverWireless,
	/// Failing isn't an error: the headset may be off or have another address.
	Reconnect(String),
	DisconnectWireless(String),
	Install {
		serial: String,
		path: PathBuf,
		streaming: bool,
	},
	ReviewScript {
		task: TaskId,
		decision: ReviewDecision,
	},
	CancelTask(TaskId),
	/// With `serial`, installs it on that headset afterwards.
	Download {
		game: Game,
		serial: Option<String>,
		streaming: bool,
	},
	/// Only send this after the user agreed to share the app.
	Contribute {
		serial: String,
		package: String,
		name: String,
	},
	IgnoreContribution(String),
	/// Copy an installed app (APK and OBB) into a new folder inside `dest`.
	SaveApp {
		serial: String,
		app: AppInfo,
		dest: PathBuf,
		/// Also back up the saves into the folder, to move the game whole.
		with_saves: bool,
	},
	HoldUpdates {
		package: String,
		hold: bool,
	},
	/// Star (`on`) or unstar a package in the catalog.
	SetFavorite {
		package: String,
		on: bool,
	},
	/// Hide (`on`) or show again a package in the catalog.
	SetHidden {
		package: String,
		on: bool,
	},
	/// Negative is earlier.
	MoveDownload {
		task: TaskId,
		delta: isize,
	},
	SyncCatalog,
	/// Answered with [`Event::GameInfo`]; a new request drops the one before.
	GameInfo(String),
	/// Only send this after the user agreed to the Android SDK terms.
	InstallAdb,
	InstallRclone,
	/// Output comes back as [`Event::Shell`] with the same `id`.
	Shell {
		id: u64,
		serial: String,
		command: String,
	},
	/// The headset ends it when the connection closes.
	StopShell(u64),
	/// Answered with [`Event::RenameAnalysis`] carrying the same `id`.
	AnalyzeRename {
		id: u64,
		path: PathBuf,
	},
	/// Answered with [`Event::Inspection`] carrying the same `id`.
	Inspect {
		id: u64,
		path: PathBuf,
	},
	/// Into the downloads folder. Answered with [`Event::CopyStarted`]
	/// carrying the same `id`.
	BuildCopy {
		id: u64,
		source: PathBuf,
		new_package: String,
		/// The user's replacement for the Platform SDK loader.
		loader: Option<PathBuf>,
		debuggable: bool,
		/// Common name for a new signing key.
		key_name: Option<String>,
		title: String,
	},
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInfo {
	pub package: String,
	pub name: String,
	pub version_code: Option<u64>,
}

impl From<AppInfo> for headset::AppRef {
	fn from(app: AppInfo) -> Self {
		Self {
			package: app.package,
			name: app.name,
			version_code: app.version_code,
		}
	}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdbStatus {
	Starting,
	Running {
		version: u32,
	},
	Unavailable(String),
	/// The adb binary isn't there; it can be installed with [`Command::InstallAdb`].
	Missing(String),
}

#[derive(Debug)]
pub enum Event {
	SettingsSaved(Settings),
	SettingsSaveFailed(String),
	AdbStatus(AdbStatus),
	DevicesChanged(Vec<DeviceEntry>),
	DeviceInfo {
		serial: String,
		info: std::result::Result<DeviceInfo, String>,
	},
	/// Names read from the APKs of installed apps, by package.
	AppLabels {
		serial: String,
		labels: std::collections::HashMap<String, String>,
	},
	TaskUpdated(TaskSnapshot),
	/// `None` when there is no mirror or it was never synced.
	CatalogLoaded(Option<Arc<Catalog>>),
	CatalogStatus(CatalogStatus),
	/// Can come twice: the texts first, then with the screenshots. `None` if
	/// nothing was found.
	GameInfo {
		package: String,
		info: Option<Arc<crate::catalog::GameInfo>>,
	},
	/// Sent whenever it changes.
	MirrorHealth(crate::catalog::MirrorHealth),
	/// Answer with [`Command::ReviewScript`].
	ScriptReview {
		task: TaskId,
		title: String,
		analysis: ScriptAnalysis,
	},
	HeadsetDetails {
		serial: String,
		details: std::result::Result<
			(
				crate::adb::DeviceDetails,
				HashMap<String, crate::adb::AppUsage>,
			),
			String,
		>,
	},
	Backups(Vec<crate::saves::Backup>),
	AppUpdate(crate::app_update::AppRelease),
	AppUpdateReady(crate::app_update::ReadyUpdate),
	Leftovers {
		serial: String,
		result: std::result::Result<Vec<crate::adb::Leftover>, String>,
	},
	/// Headsets announcing wireless adb on the network.
	MdnsServices(std::result::Result<Vec<crate::adb::MdnsService>, String>),
	DirListing {
		serial: String,
		path: String,
		result: std::result::Result<Vec<crate::adb::RemoteEntry>, String>,
	},
	SaveFiles {
		serial: String,
		package: String,
		result: std::result::Result<Vec<crate::save_edit::SaveFile>, String>,
	},
	TextFile {
		serial: String,
		path: String,
		result: std::result::Result<crate::save_edit::Opened, String>,
	},
	TextFileWritten {
		serial: String,
		path: String,
		ok: bool,
	},
	/// Ask again with [`Command::ListBackups`].
	BackupsChanged,
	/// rclone can be installed with [`Command::InstallRclone`].
	RcloneMissing,
	Downloads(Vec<crate::downloaded::DownloadedRelease>),
	Shell {
		id: u64,
		output: ShellEvent,
	},
	RenameAnalysis {
		id: u64,
		result: std::result::Result<crate::rename::Analysis, String>,
	},
	Inspection {
		id: u64,
		result: std::result::Result<Box<crate::rename::Inspection>, String>,
	},
	/// Its progress comes as [`Event::TaskUpdated`] for this `task`.
	CopyStarted {
		id: u64,
		task: TaskId,
	},
	Notice(String),
	Error(String),
}
