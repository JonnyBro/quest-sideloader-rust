use rust_i18n::t;

use super::EventSink;
use super::task::{TaskEntry, TaskKind, TaskSnapshot, TaskState, Tracker, blocking_with_cancel};
use crate::rename::{BuildRequest, KeyStore, build};

pub(super) fn spawn(
	id: u64,
	request: BuildRequest,
	keys: KeyStore,
	title: String,
	sink: EventSink,
) -> TaskEntry {
	let tracker = Tracker::new(
		TaskSnapshot::new(id, TaskKind::Rename, None, title, t!("task.starting")),
		sink,
	);
	let t = tracker.clone();
	let handle = tokio::spawn(async move {
		let reporter = t.clone();
		let result = blocking_with_cancel(move |cancel| {
			build(&request, &keys, &|u| reporter.report(u), cancel)
		})
		.await;
		match result {
			Ok(Ok(out)) => {
				let stage = t!("ren.built", path = out.display()).into_owned();
				t.finish(TaskState::Done, Some(stage), Some(out));
			}
			Ok(Err(e)) => {
				tracing::error!("{e}");
				t.finish(TaskState::Failed(e.to_string()), None, None);
			}
			Err(e) => t.finish(TaskState::Failed(e.to_string()), None, None),
		}
	});
	TaskEntry::running(&handle, tracker)
}
