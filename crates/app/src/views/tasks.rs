//! The task list. The logs panel shows every task; the downloads tab shows
//! the downloads that are still running or queued.

use rust_i18n::t;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{
	ActiveTheme, Disableable, Icon, IconName, Sizable, Theme, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::*;
use quest_sideloader_core::{AppInfo, Command, Engine, TaskId, TaskKind, TaskSnapshot, TaskState};

use crate::theme::Mono;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TasksMode {
	All,
	ActiveDownloads,
}

pub struct TasksView {
	engine: Rc<Engine>,
	mode: TasksMode,
	tasks: Vec<TaskSnapshot>,
	open_warnings: Vec<TaskId>,
	target: Option<(String, String)>,
}

impl TasksView {
	pub fn new(engine: Rc<Engine>, mode: TasksMode) -> Self {
		Self {
			engine,
			mode,
			tasks: Vec::new(),
			open_warnings: Vec::new(),
			target: None,
		}
	}

	pub fn on_task(&mut self, snapshot: TaskSnapshot, cx: &mut Context<Self>) {
		match self.tasks.iter_mut().find(|t| t.id == snapshot.id) {
			// A late progress update must not bring back a task that was cancelled.
			Some(existing) if existing.state.is_finished() => {}
			Some(existing) => *existing = snapshot,
			None => self.tasks.push(snapshot),
		}
		cx.notify();
	}

	pub fn set_target(&mut self, target: Option<(String, String)>, cx: &mut Context<Self>) {
		self.target = target;
		cx.notify();
	}

	/// A download of `title` is running or queued.
	pub fn downloading(&self, title: &str) -> bool {
		self.tasks
			.iter()
			.any(|t| t.kind == TaskKind::Download && !t.state.is_finished() && t.title == title)
	}

	fn shown(&self, task: &TaskSnapshot) -> bool {
		match self.mode {
			TasksMode::All => true,
			TasksMode::ActiveDownloads => {
				task.kind == TaskKind::Download && !task.state.is_finished()
			}
		}
	}

	fn dismiss_finished(&mut self, cx: &mut Context<Self>) {
		self.tasks.retain(|t| !t.state.is_finished());
		cx.notify();
	}

	fn header(&self, any_finished: bool, cx: &mut Context<Self>) -> impl IntoElement {
		let theme = cx.theme();
		let title = match self.mode {
			TasksMode::All => t!("tasks.title"),
			TasksMode::ActiveDownloads => t!("dl.queue"),
		};
		h_flex()
			.gap_3()
			.child(
				div()
					.text_color(theme.muted_foreground)
					.child(title.into_owned()),
			)
			.child(div().flex_1())
			.when(any_finished, |h| {
				h.child(
					Button::new("clear-finished")
						.label(t!("tasks.clear"))
						.outline()
						.xsmall()
						.on_click(cx.listener(|this, _, _, cx| this.dismiss_finished(cx))),
				)
			})
	}

	fn task_row(
		&self,
		ix: usize,
		task: &TaskSnapshot,
		queued: &[TaskId],
		theme: &Theme,
		cx: &mut Context<Self>,
	) -> impl IntoElement {
		let kind = task_kind(task);
		let id = task.id;
		let state = match &task.state {
			TaskState::Queued => div()
				.text_sm()
				.text_color(theme.muted_foreground)
				.child(task.stage.clone())
				.into_any_element(),
			TaskState::Running | TaskState::AwaitingReview => v_flex()
				.gap_1()
				.text_sm()
				.child(match task.progress {
					Some(p) => h_flex()
						.gap_2()
						.child(
							Progress::new(("task-progress", ix))
								.value(p * 100.)
								.flex_1()
								.max_w(px(360.)),
						)
						.child(div().mono(cx).child(format!("{:.0}%", p * 100.)))
						.into_any_element(),
					None => Spinner::new().small().into_any_element(),
				})
				.child(
					h_flex()
						.gap_3()
						.min_w_0()
						.child(div().truncate().child(task.stage.clone()))
						.children(task.detail.clone().map(|d| {
							div()
								.truncate()
								.text_color(theme.muted_foreground)
								.mono(cx)
								.child(d)
						})),
				)
				.into_any_element(),
			TaskState::Done => v_flex()
				.gap_1()
				.text_sm()
				.child(div().text_color(theme.success).child(task.stage.clone()))
				.children(task.output.as_ref().map(|path| {
					div()
						.min_w_0()
						.truncate()
						.text_color(theme.muted_foreground)
						.mono(cx)
						.child(path.display().to_string())
				}))
				.into_any_element(),
			TaskState::Cancelled => div()
				.text_sm()
				.text_color(theme.muted_foreground)
				.child(t!("tasks.cancelled").into_owned())
				.into_any_element(),
			TaskState::Failed(error) => div()
				.text_sm()
				.text_color(theme.danger)
				.child(error.clone())
				.into_any_element(),
		};

		let mut buttons = h_flex().gap_1().flex_shrink_0();
		if task.state.is_finished() {
			if let (Some(path), Some((serial, name))) = (&task.output, &self.target) {
				let (path, serial) = (path.clone(), serial.clone());
				buttons = buttons.child(
					Button::new(("install-output", ix))
						.label(t!("common.install"))
						.primary()
						.xsmall()
						.tooltip(t!("common.install_on", name = name))
						.on_click(cx.listener(move |this, _, _, _| {
							this.engine.send(Command::Install {
								serial: serial.clone(),
								path: path.clone(),
								streaming: true,
							})
						})),
				);
			}
			if let (TaskState::Failed(_), Some(conflict), Some(serial)) =
				(&task.state, &task.conflict, &task.serial)
			{
				let (conflict, serial, name) =
					(conflict.clone(), serial.clone(), task.title.clone());
				buttons = buttons.child(
					Button::new(("reinstall", ix))
						.label(t!("tasks.reinstall"))
						.primary()
						.xsmall()
						.tooltip(t!("tasks.reinstall_hint"))
						.on_click(cx.listener(move |this, _, _, _| {
							this.engine.send(Command::ReinstallKeepingSaves {
								serial: serial.clone(),
								app: AppInfo {
									package: conflict.package.clone(),
									name: name.clone(),
									version_code: None,
								},
								source: conflict.source.clone(),
								remove_source: conflict.remove_after,
								streaming: conflict.streaming,
							})
						})),
				);
			}
			if let (TaskState::Failed(_), Some(broken), Some(serial)) =
				(&task.state, &task.broken_stream, &task.serial)
			{
				let (broken, serial) = (broken.clone(), serial.clone());
				buttons = buttons.child(
					Button::new(("no-stream", ix))
						.label(t!("lib.install_no_stream"))
						.primary()
						.xsmall()
						.tooltip(t!("lib.install_no_stream_tip"))
						.on_click(cx.listener(move |this, _, _, _| {
							this.engine.send(Command::RetryWithoutStreaming {
								serial: serial.clone(),
								source: broken.source.clone(),
								remove_source: broken.remove_after,
							})
						})),
				);
			}
			buttons = buttons.child(
				Button::new(("dismiss", ix))
					.icon(Icon::new(IconName::Close))
					.ghost()
					.xsmall()
					.tooltip(t!("tasks.dismiss"))
					.on_click(cx.listener(move |this, _, _, cx| {
						this.tasks.retain(|t| t.id != id);
						cx.notify();
					})),
			);
		} else {
			if let Some(position) = queued.iter().position(|q| *q == id) {
				let move_by = |delta: isize| {
					cx.listener(move |this: &mut Self, _, _, _| {
						this.engine.send(Command::MoveDownload { task: id, delta })
					})
				};
				buttons = buttons
					.child(
						Button::new(("sooner", ix))
							.icon(Icon::new(IconName::ArrowUp))
							.ghost()
							.xsmall()
							.tooltip(t!("tasks.sooner"))
							.disabled(position == 0)
							.on_click(move_by(-1)),
					)
					.child(
						Button::new(("later", ix))
							.icon(Icon::new(IconName::ArrowDown))
							.ghost()
							.xsmall()
							.tooltip(t!("tasks.later"))
							.disabled(position + 1 >= queued.len())
							.on_click(move_by(1)),
					);
			}
			// A firmware update can't be stopped once the headset is writing it.
			if task.kind != TaskKind::Firmware {
				buttons = buttons.child(
					Button::new(("cancel", ix))
						.label(t!("common.cancel"))
						.outline()
						.xsmall()
						.on_click(cx.listener(move |this, _, _, _| {
							this.engine.send(Command::CancelTask(id))
						})),
				);
			}
		}

		let warnings_open = self.open_warnings.contains(&id);
		let warnings = (!task.warnings.is_empty()).then(|| {
			v_flex()
				.gap_1()
				.child(
					Button::new(("warnings", ix))
						.label(t!("tasks.warnings", n = task.warnings.len()))
						.icon(Icon::new(if warnings_open {
							IconName::ChevronDown
						} else {
							IconName::ChevronRight
						}))
						.ghost()
						.xsmall()
						.on_click(cx.listener(move |this, _, _, cx| {
							if let Some(pos) = this.open_warnings.iter().position(|w| *w == id) {
								this.open_warnings.remove(pos);
							} else {
								this.open_warnings.push(id);
							}
							cx.notify();
						})),
				)
				.when(warnings_open, |d| {
					d.children(task.warnings.iter().map(|w| {
						div()
							.pl_4()
							.text_sm()
							.text_color(theme.warning)
							.child(w.clone())
					}))
				})
		});

		v_flex()
			.p_3()
			.gap_2()
			.rounded(theme.radius_lg)
			.border_1()
			.border_color(theme.border)
			.bg(theme.muted)
			.child(
				h_flex()
					.gap_3()
					.child(
						v_flex()
							.flex_1()
							.min_w_0()
							.child(div().truncate().child(task.title.clone()))
							.child(
								div()
									.truncate()
									.text_sm()
									.text_color(theme.muted_foreground)
									.child(kind),
							),
					)
					.child(buttons),
			)
			.child(state)
			.children(warnings)
	}
}

fn task_kind(task: &TaskSnapshot) -> String {
	match (task.kind, &task.serial) {
		(TaskKind::Download, Some(serial)) => t!("tasks.kind_download_install", serial = serial),
		(TaskKind::Download, None) => t!("tasks.kind_download"),
		(TaskKind::Install, Some(serial)) => t!("tasks.kind_install_on", serial = serial),
		(TaskKind::Install, None) => t!("tasks.kind_install"),
		(TaskKind::Upload, Some(serial)) => t!("tasks.kind_upload_on", serial = serial),
		(TaskKind::Upload, None) => t!("tasks.kind_upload"),
		(TaskKind::Backup, _) => t!("tasks.kind_backup"),
		(TaskKind::Restore, _) => t!("tasks.kind_restore"),
		(TaskKind::Uninstall, _) => t!("tasks.kind_uninstall"),
		(TaskKind::AdbSetup, _) => t!("tasks.kind_adb"),
		(TaskKind::RcloneSetup, _) => t!("tasks.kind_rclone"),
		(TaskKind::Rename, _) => t!("tasks.kind_rename"),
		(TaskKind::PullFiles, _) => t!("tasks.kind_pull_files"),
		(TaskKind::PushFiles, _) => t!("tasks.kind_push_files"),
		(TaskKind::PasteFiles, _) => t!("tasks.kind_paste_files"),
		(TaskKind::Firmware, _) => t!("tasks.kind_firmware"),
		(TaskKind::SaveApp, _) => t!("tasks.kind_save_app"),
		(TaskKind::AppUpdate, _) => t!("tasks.kind_app_update"),
	}
	.into_owned()
}

impl Render for TasksView {
	fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		let theme = cx.theme().clone();
		let queued: Vec<TaskId> = self
			.tasks
			.iter()
			.filter(|t| t.state == TaskState::Queued)
			.map(|t| t.id)
			.collect();
		// Active first, newest finished below them.
		let mut ordered: Vec<&TaskSnapshot> = self
			.tasks
			.iter()
			.filter(|t| !t.state.is_finished() && self.shown(t))
			.collect();
		ordered.extend(
			self.tasks
				.iter()
				.rev()
				.filter(|t| t.state.is_finished() && self.shown(t)),
		);
		let any_finished = ordered.iter().any(|t| t.state.is_finished());
		let rows: Vec<AnyElement> = ordered
			.into_iter()
			.enumerate()
			.map(|(ix, task)| {
				self.task_row(ix, task, &queued, &theme, cx)
					.into_any_element()
			})
			.collect();
		match self.mode {
			TasksMode::ActiveDownloads if rows.is_empty() => div().into_any_element(),
			TasksMode::ActiveDownloads => v_flex()
				.px_5()
				.pb_3()
				.gap_2()
				.child(self.header(any_finished, cx))
				.children(rows)
				.into_any_element(),
			TasksMode::All => v_flex()
				.size_full()
				.child(
					div()
						.px_3()
						.py_1()
						.border_b_1()
						.border_color(theme.border)
						.text_sm()
						.child(self.header(any_finished, cx)),
				)
				.child(
					div().flex_1().min_h_0().overflow_y_scrollbar().child(
						v_flex()
							.p_2()
							.pr_4()
							.gap_2()
							.when(rows.is_empty(), |list| {
								list.child(
									div()
										.p_2()
										.text_sm()
										.text_color(theme.muted_foreground)
										.child(t!("tasks.none").into_owned()),
								)
							})
							.children(rows),
					),
				)
				.into_any_element(),
		}
	}
}
