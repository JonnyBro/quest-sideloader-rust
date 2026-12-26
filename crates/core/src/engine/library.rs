use rust_i18n::t;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use tokio::task::JoinHandle;

use super::{Event, EventSink};
use crate::catalog::{self, Catalog, CatalogError, Fetcher, Mirror, SyncStage};
use crate::mirror_key::MirrorKeys;

/// A synced catalog older than this is refreshed automatically.
const STALE_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(150);

#[derive(Debug, Clone, PartialEq)]
pub enum CatalogStatus {
	Idle,
	Syncing {
		stage: String,
		progress: Option<f32>,
	},
	Failed {
		error: String,
		/// Nothing went to the mirror: it needs a key and there is none yet.
		no_key: bool,
	},
}

/// Remembers the catalog it last announced, for the engine's own use.
#[derive(Clone)]
struct LibrarySink {
	sink: EventSink,
	current: Arc<Mutex<Option<Arc<Catalog>>>>,
}

impl LibrarySink {
	fn emit(&self, event: Event) {
		if let Event::CatalogLoaded(catalog) = &event {
			*self.current.lock().expect("catalog lock poisoned") = catalog.clone();
		}
		self.sink.emit(event);
	}
}

pub(super) struct Library {
	fetcher: Fetcher,
	root: PathBuf,
	sink: LibrarySink,
	job: Option<JoinHandle<()>>,
	limit: (u64, u8),
	/// The last one that worked, or that the mirror called too frequent.
	last_manual_sync: Arc<Mutex<Option<Instant>>>,
}

/// Manual syncs closer together than this are refused, to spare the mirror.
const SYNC_COOLDOWN: Duration = Duration::from_secs(10 * 60);

impl Library {
	pub fn new(
		rclone_path: Option<PathBuf>,
		root: PathBuf,
		keys: MirrorKeys,
		sink: EventSink,
	) -> Self {
		let health_sink = sink.clone();
		let fetcher = Fetcher::new(rclone_path)
			.expect("HTTP client with default TLS settings")
			.with_keys(keys)
			.on_health(move |health| health_sink.emit(Event::MirrorHealth(health)));
		let sink = LibrarySink {
			sink,
			current: Arc::new(Mutex::new(None)),
		};
		Self {
			fetcher,
			root,
			sink,
			job: None,
			limit: (0, 1),
			last_manual_sync: Arc::default(),
		}
	}

	pub fn current(&self) -> Option<Arc<Catalog>> {
		self.sink
			.current
			.lock()
			.expect("catalog lock poisoned")
			.clone()
	}

	pub fn fetcher(&self) -> &Fetcher {
		&self.fetcher
	}

	pub fn set_bandwidth_limit(&mut self, bytes_per_sec: u64, parallel: u8) {
		self.limit = (bytes_per_sec, parallel);
		self.fetcher.set_bandwidth_limit(bytes_per_sec, parallel);
	}

	pub fn set_rclone_path(&mut self, path: Option<PathBuf>) {
		match Fetcher::new(path) {
			Ok(fetcher) => {
				let fetcher = fetcher.sharing_state_of(&self.fetcher);
				fetcher.set_bandwidth_limit(self.limit.0, self.limit.1);
				self.fetcher = fetcher;
			}
			Err(e) => self.sink.emit(Event::Error(e.to_string())),
		}
	}

	fn busy(&self) -> bool {
		self.job.as_ref().is_some_and(|j| !j.is_finished())
	}

	/// Cancels whatever the previous mirror was doing.
	pub fn activate(&mut self, mirror: Option<Mirror>) {
		if let Some(job) = self.job.take() {
			job.abort();
		}
		let sink = self.sink.clone();
		let Some(mirror) = mirror else {
			sink.emit(Event::CatalogLoaded(None));
			sink.emit(Event::CatalogStatus(CatalogStatus::Idle));
			return;
		};
		let fetcher = self.fetcher.clone();
		let root = self.root.clone();
		self.job = Some(tokio::spawn(async move {
			fetcher.announce_health(&mirror).await;
			let cached = {
				let (root, id) = (root.clone(), mirror.id.clone());
				tokio::task::spawn_blocking(move || Catalog::load(&root, &id)).await
			};
			let fresh = match cached {
				Ok(Ok(Some(catalog))) => {
					let age = SystemTime::now()
						.duration_since(catalog.synced_at)
						.unwrap_or_default();
					sink.emit(Event::CatalogLoaded(Some(Arc::new(catalog))));
					age < STALE_AFTER
				}
				Ok(Ok(None)) => {
					sink.emit(Event::CatalogLoaded(None));
					false
				}
				Ok(Err(e)) => {
					tracing::warn!("cached catalog unreadable: {e}");
					sink.emit(Event::CatalogLoaded(None));
					false
				}
				Err(e) => {
					tracing::error!("catalog load task failed: {e}");
					false
				}
			};
			if fresh {
				sink.emit(Event::CatalogStatus(CatalogStatus::Idle));
			} else {
				run_sync(&fetcher, &mirror, &root, &sink).await;
			}
		}));
	}

	pub fn sync(&mut self, mirror: Option<Mirror>) {
		if self.busy() {
			return;
		}
		let last_sync = *self.last_manual_sync.lock().expect("sync lock poisoned");
		if let Some(last) = last_sync
			&& last.elapsed() < SYNC_COOLDOWN
		{
			let wait = (SYNC_COOLDOWN - last.elapsed()).as_secs().div_ceil(60);
			self.sink
				.emit(Event::Notice(t!("lib.cooldown", wait = wait).into_owned()));
			return;
		}
		let Some(mirror) = mirror else {
			self.sink
				.emit(Event::Error(t!("lib.no_mirror").into_owned()));
			return;
		};
		let (fetcher, root, sink) = (self.fetcher.clone(), self.root.clone(), self.sink.clone());
		let last_sync = self.last_manual_sync.clone();
		self.job = Some(tokio::spawn(async move {
			if run_sync(&fetcher, &mirror, &root, &sink).await {
				*last_sync.lock().expect("sync lock poisoned") = Some(Instant::now());
			}
		}));
	}

	pub fn abort(&mut self) {
		if let Some(job) = self.job.take() {
			job.abort();
		}
	}
}

/// Returns whether the next manual sync has to wait.
async fn run_sync(
	fetcher: &Fetcher,
	mirror: &Mirror,
	root: &std::path::Path,
	sink: &LibrarySink,
) -> bool {
	let last = Mutex::new(Instant::now() - PROGRESS_INTERVAL);
	let report = |stage: SyncStage| {
		let mut last = last.lock().expect("progress lock poisoned");
		if last.elapsed() < PROGRESS_INTERVAL {
			return;
		}
		*last = Instant::now();
		let (stage, progress) = match stage {
			SyncStage::Downloading { done, total } => (
				t!("lib.downloading_meta", size = crate::format_bytes(done)).into_owned(),
				total.filter(|&t| t > 0).map(|t| done as f32 / t as f32),
			),
			SyncStage::Extracting { done, total } => (
				t!("lib.unpacking_meta").into_owned(),
				(total > 0).then_some(done as f32 / total as f32),
			),
		};
		sink.emit(Event::CatalogStatus(CatalogStatus::Syncing {
			stage,
			progress,
		}));
	};
	sink.emit(Event::CatalogStatus(CatalogStatus::Syncing {
		stage: t!("lib.connecting", name = mirror.name).into_owned(),
		progress: None,
	}));

	let kind = match &mirror.kind {
		crate::catalog::MirrorKind::Http { .. } => "http",
		crate::catalog::MirrorKind::Rclone { .. } => "rclone",
	};
	tracing::info!(
		mirror = %mirror.name,
		kind,
		api_key = fetcher.keys().sends_to(mirror),
		"sync started"
	);
	let started = Instant::now();
	match catalog::sync(fetcher, mirror, root, &report).await {
		Ok(catalog) => {
			tracing::info!(
				mirror = %mirror.name,
				games = catalog.games.len(),
				can_upload = catalog.upload_target().is_some(),
				elapsed = ?started.elapsed(),
				"sync finished"
			);
			tracing::info!("synced {} games from {}", catalog.games.len(), mirror.name);
			sink.emit(Event::CatalogLoaded(Some(Arc::new(catalog))));
			sink.emit(Event::CatalogStatus(CatalogStatus::Idle));
			true
		}
		Err(e) => {
			let no_key = matches!(e, CatalogError::NoKey(_));
			// A key that isn't ready yet is normal for a while, so this only warns.
			if no_key {
				tracing::warn!("sync with {} skipped: {e}", mirror.name);
			} else {
				tracing::error!("sync with {} failed: {e}", mirror.name);
			}
			sink.emit(Event::CatalogStatus(CatalogStatus::Failed {
				error: describe(&e, fetcher.keys(), mirror),
				no_key,
			}));
			if matches!(e, CatalogError::RcloneNotFound(_)) {
				sink.emit(Event::RcloneMissing);
			}
			matches!(e, CatalogError::Status { status: 429, .. })
		}
	}
}

fn describe(e: &CatalogError, keys: &MirrorKeys, mirror: &Mirror) -> String {
	let refused = matches!(
		e,
		CatalogError::Status {
			status: 401 | 403,
			..
		}
	);
	if refused && keys.sends_to(mirror) {
		t!("lib.refused", error = e).into_owned()
	} else if refused && keys.is_key_mirror(mirror) {
		t!("lib.refused_no_key", error = e).into_owned()
	} else {
		e.to_string()
	}
}
