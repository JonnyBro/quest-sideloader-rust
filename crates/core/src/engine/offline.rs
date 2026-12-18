//! Apps cut off from the network, kept per headset: the firewall forgets its
//! rules on restart, so they go back when the headset connects.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use rust_i18n::t;

use super::{Event, EventSink};
use crate::adb::Device;

pub(super) type Shared = Arc<Mutex<OfflineApps>>;

pub(super) struct OfflineApps {
	file: PathBuf,
	/// Packages by hardware serial: USB and Wi-Fi serials are one headset.
	by_headset: BTreeMap<String, BTreeSet<String>>,
	/// Headsets already told this run that there's no root to restore with.
	warned: HashSet<String>,
	/// Both serials of a headset connect at once; one restore is enough.
	restoring: HashSet<String>,
}

impl OfflineApps {
	pub(super) fn load(file: PathBuf) -> Shared {
		let by_headset = std::fs::read_to_string(&file)
			.ok()
			.and_then(|text| serde_json::from_str(&text).ok())
			.unwrap_or_default();
		Arc::new(Mutex::new(Self {
			file,
			by_headset,
			warned: HashSet::new(),
			restoring: HashSet::new(),
		}))
	}

	fn update(&mut self, headset: &str, change: impl FnOnce(&mut BTreeSet<String>)) {
		let packages = self.by_headset.entry(headset.to_owned()).or_default();
		change(packages);
		if packages.is_empty() {
			self.by_headset.remove(headset);
		}
		let result = serde_json::to_string_pretty(&self.by_headset)
			.map_err(std::io::Error::other)
			.and_then(|text| std::fs::write(&self.file, text));
		if let Err(e) = result {
			tracing::warn!("couldn't save {}: {e}", self.file.display());
		}
	}
}

fn lock(store: &Shared) -> MutexGuard<'_, OfflineApps> {
	store.lock().unwrap_or_else(|e| e.into_inner())
}

/// The hardware serial: USB and Wi-Fi serials of one headset differ.
pub(super) async fn headset_id(device: &Device) -> Option<String> {
	device
		.getprop("ro.serialno")
		.await
		.ok()
		.filter(|s| !s.is_empty())
}

pub(super) async fn remember(device: &Device, store: &Shared, package: &str, offline: bool) {
	let Some(headset) = headset_id(device).await else {
		return;
	};
	lock(store).update(&headset, |packages| {
		if offline {
			packages.insert(package.to_owned());
		} else {
			packages.remove(package);
		}
	});
}

/// Without root this only says so, once a run: the rules can't even be read.
pub(super) async fn restore(device: &Device, store: &Shared, sink: &EventSink) {
	let Some(headset) = headset_id(device).await else {
		return;
	};
	let wanted: Vec<String> = {
		let mut store = lock(store);
		let wanted = store
			.by_headset
			.get(&headset)
			.map(|p| p.iter().cloned().collect())
			.unwrap_or_default();
		if !store.restoring.insert(headset.clone()) {
			return;
		}
		wanted
	};
	if !wanted.is_empty() {
		restore_on(device, store, sink, &headset, &wanted).await;
	}
	lock(store).restoring.remove(&headset);
}

async fn restore_on(
	device: &Device,
	store: &Shared,
	sink: &EventSink,
	headset: &str,
	wanted: &[String],
) {
	if !device.has_root().await {
		if lock(store).warned.insert(headset.to_owned()) {
			sink.emit(Event::Notice(
				t!("eng.offline_no_root", n = wanted.len()).into_owned(),
			));
		}
		return;
	}
	match device.restore_offline(wanted).await {
		Ok((restored, gone)) => {
			if !gone.is_empty() {
				lock(store).update(headset, |packages| {
					for package in &gone {
						packages.remove(package);
					}
				});
			}
			if !restored.is_empty() {
				sink.emit(Event::Notice(
					t!(
						"eng.offline_restored",
						n = restored.len(),
						apps = restored.join(", ")
					)
					.into_owned(),
				));
			}
		}
		Err(e) => sink.emit(Event::Error(
			t!("eng.offline_restore_failed", error = e).into_owned(),
		)),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn sink() -> (EventSink, std::sync::mpsc::Receiver<Event>) {
		let (tx, rx) = std::sync::mpsc::channel();
		(
			EventSink {
				tx,
				notify: Arc::new(|| {}),
			},
			rx,
		)
	}

	#[tokio::test]
	async fn remembers_apps_and_warns_once_without_root() {
		let fake = crate::adb::testing::FakeAdb::start().await;
		let device =
			crate::adb::AdbServer::with_port(Some("/no/adb".into()), fake.port).device("SER1");
		fake.recorded
			.lock()
			.unwrap()
			.answer("getprop ro.serialno", "HW1\n");
		let dir = tempfile::tempdir().unwrap();
		let file = dir.path().join("offline-apps.json");
		let store = OfflineApps::load(file.clone());
		remember(&device, &store, "com.a", true).await;
		remember(&device, &store, "com.b", true).await;
		remember(&device, &store, "com.b", false).await;
		let again = OfflineApps::load(file);
		assert_eq!(
			lock(&again)
				.by_headset
				.get("HW1")
				.map(|p| p.iter().cloned().collect::<Vec<_>>()),
			Some(vec!["com.a".to_owned()])
		);
		// Root is off in tests: the rules can't be put back, only reported.
		let (sink, events) = sink();
		restore(&device, &again, &sink).await;
		restore(&device, &again, &sink).await;
		let notices = events
			.try_iter()
			.filter(|e| matches!(e, Event::Notice(_)))
			.count();
		assert_eq!(notices, 1);
		assert!(lock(&again).restoring.is_empty());
	}
}
