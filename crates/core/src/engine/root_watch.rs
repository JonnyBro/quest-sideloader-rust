//! Headsets where root worked before, so losing it (some roots don't survive
//! a restart) is said out loud instead of root features quietly going away.

use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use rust_i18n::t;

use super::{Event, EventSink};
use crate::adb::Device;

/// Right after boot `su` may not answer yet.
const RETRY_AFTER: Duration = Duration::from_secs(15);

pub(super) type Shared = Arc<Mutex<RootedHeadsets>>;

pub(super) struct RootedHeadsets {
	file: PathBuf,
	serials: BTreeSet<String>,
	/// Both serials of a headset connect at once; one check is enough.
	checking: HashSet<String>,
}

impl RootedHeadsets {
	pub(super) fn load(file: PathBuf) -> Shared {
		let serials = std::fs::read_to_string(&file)
			.ok()
			.and_then(|text| serde_json::from_str(&text).ok())
			.unwrap_or_default();
		Arc::new(Mutex::new(Self {
			file,
			serials,
			checking: HashSet::new(),
		}))
	}

	fn add(&mut self, headset: String) {
		if !self.serials.insert(headset) {
			return;
		}
		let result = serde_json::to_string_pretty(&self.serials)
			.map_err(std::io::Error::other)
			.and_then(|text| std::fs::write(&self.file, text));
		if let Err(e) = result {
			tracing::warn!("couldn't save {}: {e}", self.file.display());
		}
	}
}

fn lock(store: &Shared) -> MutexGuard<'_, RootedHeadsets> {
	store.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) async fn check(device: Device, store: Shared, sink: EventSink) {
	if !crate::adb::root_allowed() {
		return;
	}
	let Some(headset) = super::offline::headset_id(&device).await else {
		return;
	};
	if !lock(&store).checking.insert(headset.clone()) {
		return;
	}
	if device.has_root().await {
		lock(&store).add(headset.clone());
	} else if lock(&store).serials.contains(&headset) {
		tokio::time::sleep(RETRY_AFTER).await;
		if !device.has_root().await && crate::adb::root_allowed() {
			tracing::warn!(serial = %device.serial(), "root worked here before, not now");
			sink.emit(Event::Notice(t!("eng.root_lost").into_owned()));
		}
	}
	lock(&store).checking.remove(&headset);
}
