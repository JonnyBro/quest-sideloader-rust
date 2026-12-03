use rust_i18n::t;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, IconName, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use quest_sideloader_core::catalog::{Catalog, Game};
use quest_sideloader_core::downloaded::DownloadedRelease;
use quest_sideloader_core::{Command, Engine, TaskSnapshot, format_bytes};

use crate::icons::AppIcon;
use crate::theme::Mono;
use crate::views::tasks::{TasksMode, TasksView};
use crate::widgets::{
	Confirm, column_header, confirm, content_width, fit_columns, format_date, open_folder,
	send_item, soft_tag, table_row,
};

const ROW_HEIGHT: f32 = 44.;
const COVER: (f32, f32) = (56., 31.5);
const NAME_MIN: f32 = 220.;
const SIZE_W: f32 = 100.;
const DATE_W: f32 = 150.;
const ACTIONS_W: f32 = 270.;

pub enum DownloadsEvent {
	Rename(PathBuf),
	Inspect(PathBuf),
}

pub struct DownloadsView {
	engine: Rc<Engine>,
	folder: PathBuf,
	queue: Entity<TasksView>,
	releases: Option<Vec<DownloadedRelease>>,
	/// Ask the engine for the release list next time the tab is shown.
	stale: bool,
	search: Entity<InputState>,
	target: Option<(String, String)>,
	catalog: Option<Arc<Catalog>>,
	/// Which release columns fit: size, date.
	cols: [bool; 2],
	_search_changes: Subscription,
}

impl EventEmitter<DownloadsEvent> for DownloadsView {}

impl DownloadsView {
	pub fn new(
		engine: Rc<Engine>,
		folder: PathBuf,
		window: &mut Window,
		cx: &mut Context<Self>,
	) -> Self {
		let search = cx.new(|cx| InputState::new(window, cx).placeholder(t!("common.search")));
		let changes = cx.subscribe_in(&search, window, |_, _, event, _, cx| {
			if matches!(event, InputEvent::Change) {
				cx.notify();
			}
		});
		let queue = cx.new(|_| TasksView::new(engine.clone(), TasksMode::ActiveDownloads));
		Self {
			engine,
			folder,
			queue,
			releases: None,
			stale: true,
			search,
			target: None,
			catalog: None,
			cols: [true; 2],
			_search_changes: changes,
		}
	}

	pub fn on_task(&mut self, snapshot: TaskSnapshot, cx: &mut Context<Self>) {
		self.queue.update(cx, |q, cx| q.on_task(snapshot, cx));
		cx.notify();
	}

	pub fn set_releases(&mut self, releases: Vec<DownloadedRelease>, cx: &mut Context<Self>) {
		self.releases = Some(releases);
		cx.notify();
	}

	pub fn invalidate(&mut self, cx: &mut Context<Self>) {
		self.stale = true;
		cx.notify();
	}

	pub fn set_folder(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
		if self.folder != folder {
			self.folder = folder;
			self.releases = None;
			self.stale = true;
			cx.notify();
		}
	}

	pub fn set_target(&mut self, target: Option<(String, String)>, cx: &mut Context<Self>) {
		self.target = target.clone();
		self.queue.update(cx, |q, cx| q.set_target(target, cx));
		cx.notify();
	}

	pub fn set_catalog(&mut self, catalog: Option<Arc<Catalog>>, cx: &mut Context<Self>) {
		self.catalog = catalog;
		cx.notify();
	}

	fn cover(&self, release: &str) -> Option<PathBuf> {
		let catalog = self.catalog.as_ref()?;
		let game = catalog.games.iter().find(|g| g.release_name == release)?;
		catalog.thumbnail(&game.package)
	}

	fn catalog_game(&self, release: &str) -> Option<&Game> {
		self.catalog
			.as_ref()?
			.games
			.iter()
			.find(|g| g.release_name == release)
	}

	/// An unfinished download that is running or queued shows in the queue,
	/// so the list leaves it out.
	fn downloading(&self, release: &str, cx: &App) -> bool {
		self.catalog_game(release)
			.is_some_and(|game| self.queue.read(cx).downloading(&game.name))
	}

	fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
		let theme = cx.theme();
		let summary = self.releases.as_ref().map(|releases| {
			let total: u64 = releases.iter().map(|r| r.size).sum();
			t!("dl.summary", n = releases.len(), size = format_bytes(total)).into_owned()
		});
		let folder = self.folder.clone();
		h_flex()
			.px_5()
			.pt_4()
			.pb_2()
			.gap_3()
			.child(div().text_xl().child(t!("tab.downloads").into_owned()))
			.children(summary.map(|s| div().text_color(theme.muted_foreground).child(s)))
			.child(div().flex_1())
			.child(
				Button::new("refresh")
					.icon(Icon::from(AppIcon::Refresh))
					.ghost()
					.small()
					.tooltip(t!("common.refresh"))
					.on_click(
						cx.listener(|this, _, _, _| this.engine.send(Command::ListDownloads)),
					),
			)
			.child(
				Button::new("open-folder")
					.label(t!("common.open_folder"))
					.icon(Icon::new(IconName::FolderOpen))
					.small()
					.outline()
					.on_click(move |_, _, _| open_folder(&folder)),
			)
	}

	fn releases(&self, cx: &mut Context<Self>) -> AnyElement {
		let theme = cx.theme().clone();
		let Some(releases) = &self.releases else {
			return h_flex()
				.p_8()
				.justify_center()
				.child(Spinner::new())
				.into_any_element();
		};
		if releases.is_empty() {
			return v_flex()
				.p_8()
				.items_center()
				.gap_1()
				.child(div().text_lg().child(t!("dl.empty_title").into_owned()))
				.child(
					div()
						.text_color(theme.muted_foreground)
						.child(t!("dl.empty").into_owned()),
				)
				.into_any_element();
		}
		let needle = self.search.read(cx).value().trim().to_lowercase();
		let c = self.cols;
		let header = column_header(cx)
			.child(div().w(px(COVER.0)).flex_shrink_0())
			.child(
				div()
					.flex_1()
					.min_w(px(NAME_MIN))
					.child(t!("dl.col_release").into_owned()),
			)
			.when(c[0], |h| {
				h.child(
					div()
						.w(px(SIZE_W))
						.flex_shrink_0()
						.text_right()
						.child(t!("dl.col_size").into_owned()),
				)
			})
			.when(c[1], |h| {
				h.child(
					div()
						.w(px(DATE_W))
						.flex_shrink_0()
						.text_right()
						.child(t!("dl.col_date").into_owned()),
				)
			})
			.child(div().w(px(ACTIONS_W)).flex_shrink_0());
		let rows = releases
			.iter()
			.filter(|r| needle.is_empty() || r.name.to_lowercase().contains(&needle))
			.filter(|r| !r.incomplete || !self.downloading(&r.name, cx))
			.enumerate()
			.map(|(ix, release)| {
				let cover = match self.cover(&release.name) {
					Some(path) => img(path)
						.w(px(COVER.0))
						.h(px(COVER.1))
						.flex_shrink_0()
						.rounded(px(4.))
						.object_fit(ObjectFit::Cover)
						.into_any_element(),
					None => div()
						.w(px(COVER.0))
						.h(px(COVER.1))
						.flex_shrink_0()
						.rounded(px(4.))
						.bg(theme.muted)
						.into_any_element(),
				};
				let resume = release.incomplete.then(|| {
					let game = self.catalog_game(&release.name).cloned();
					Button::new(("resume", ix))
						.label(t!("dl.resume"))
						.primary()
						.xsmall()
						.disabled(game.is_none())
						.tooltip(if game.is_some() {
							t!("dl.resume_hint")
						} else {
							t!("dl.resume_unavailable")
						})
						.on_click(cx.listener(move |this, _, _, _| {
							if let Some(game) = &game {
								this.engine.send(Command::Download {
									game: game.clone(),
									serial: None,
									streaming: true,
								});
							}
						}))
				});
				let install = {
					let path = release.path.clone();
					let target = self.target.clone();
					Button::new(("install", ix))
						.label(t!("common.install"))
						.primary()
						.xsmall()
						.disabled(target.is_none())
						.tooltip(match &target {
							Some((_, name)) => t!("common.install_on", name = name),
							None => t!("dl.connect_first"),
						})
						.on_click(cx.listener(move |this, _, _, _| {
							if let Some((serial, _)) = &target {
								this.engine.send(Command::Install {
									serial: serial.clone(),
									path: path.clone(),
									streaming: true,
								});
							}
						}))
				};
				let copy = {
					let path = release.path.clone();
					Button::new(("copy", ix))
						.icon(Icon::from(AppIcon::Rename))
						.ghost()
						.xsmall()
						.tooltip(t!("dl.copy_hint"))
						.on_click(cx.listener(move |_, _, _, cx| {
							cx.emit(DownloadsEvent::Rename(path.clone()))
						}))
				};
				let inspect = {
					let path = release.path.clone();
					Button::new(("inspect", ix))
						.icon(Icon::from(AppIcon::Inspector))
						.ghost()
						.xsmall()
						.tooltip(t!("dl.details"))
						.on_click(cx.listener(move |_, _, _, cx| {
							cx.emit(DownloadsEvent::Inspect(path.clone()))
						}))
				};
				let open = {
					let path = release.path.clone();
					Button::new(("open", ix))
						.icon(Icon::new(IconName::FolderOpen))
						.ghost()
						.xsmall()
						.tooltip(t!("common.open"))
						.on_click(move |_, _, _| open_folder(&path))
				};
				let delete = {
					let engine = self.engine.clone();
					let (name, size, incomplete) =
						(release.name.clone(), release.size, release.incomplete);
					Button::new(("delete", ix))
						.icon(Icon::new(IconName::Delete))
						.ghost()
						.xsmall()
						.tooltip(t!("common.delete"))
						.on_click(move |_, window, cx| {
							ask_delete(&engine, &name, size, incomplete, window, cx)
						})
				};
				let menu = {
					let (engine, view, release) = (
						self.engine.clone(),
						cx.entity().downgrade(),
						release.clone(),
					);
					let target = self.target.clone();
					move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
						release_menu(menu, &engine, &view, &release, target.as_ref())
					}
				};
				table_row(("release", ix), ROW_HEIGHT, &theme)
					.child(cover)
					.child(
						h_flex()
							.flex_1()
							.min_w(px(NAME_MIN))
							.gap_2()
							.child(div().min_w_0().truncate().child(release.name.clone()))
							.when(release.incomplete, |d| {
								d.child(
									soft_tag(theme.warning, t!("dl.incomplete").into_owned())
										.flex_shrink_0(),
								)
							}),
					)
					.when(c[0], |r| {
						r.child(
							div()
								.w(px(SIZE_W))
								.flex_shrink_0()
								.text_right()
								.text_sm()
								.mono(cx)
								.child(format_bytes(release.size)),
						)
					})
					.when(c[1], |r| {
						r.child(
							div()
								.w(px(DATE_W))
								.flex_shrink_0()
								.text_right()
								.text_sm()
								.mono(cx)
								.child(release.modified.map(format_date).unwrap_or_default()),
						)
					})
					.child(
						h_flex()
							.w(px(ACTIONS_W))
							.flex_shrink_0()
							.gap_1()
							.justify_end()
							.map(|actions| match resume {
								Some(resume) => actions.child(resume),
								None => actions.child(install).child(copy).child(inspect),
							})
							.child(open)
							.child(delete),
					)
					.context_menu(menu)
			});
		v_flex().child(header).children(rows).into_any_element()
	}
}

fn ask_delete(
	engine: &Rc<Engine>,
	name: &str,
	size: u64,
	incomplete: bool,
	window: &mut Window,
	cx: &mut App,
) {
	let text = if incomplete {
		t!(
			"dl.delete_partial_text",
			name = name,
			size = format_bytes(size)
		)
	} else {
		t!("dl.delete_text", name = name, size = format_bytes(size))
	};
	confirm(
		engine,
		Confirm {
			title: t!("dl.delete_title").into_owned(),
			text: text.into_owned(),
			ok: t!("common.delete").into_owned(),
			danger: true,
		},
		Command::DeleteDownload {
			name: name.to_owned(),
			incomplete,
		},
		window,
		cx,
	);
}

/// The right-click menu of a release on disk; an unfinished one can only be
/// opened or deleted.
fn release_menu(
	mut menu: PopupMenu,
	engine: &Rc<Engine>,
	view: &WeakEntity<DownloadsView>,
	release: &DownloadedRelease,
	target: Option<&(String, String)>,
) -> PopupMenu {
	if !release.incomplete {
		if let Some((serial, _)) = target {
			for (label, streaming) in [
				(t!("common.install"), true),
				(t!("lib.install_no_stream"), false),
			] {
				let command = Command::Install {
					serial: serial.clone(),
					path: release.path.clone(),
					streaming,
				};
				menu = menu.item(send_item(engine, label.into_owned(), command));
			}
			menu = menu.separator();
		}
		for (label, rename) in [(t!("dl.copy_hint"), true), (t!("dl.details"), false)] {
			let (view, path) = (view.clone(), release.path.clone());
			menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
				let event = if rename {
					DownloadsEvent::Rename(path.clone())
				} else {
					DownloadsEvent::Inspect(path.clone())
				};
				let _ = view.update(cx, |_, cx| cx.emit(event));
			}));
		}
	}
	let path = release.path.clone();
	let (engine, name, size, incomplete) = (
		engine.clone(),
		release.name.clone(),
		release.size,
		release.incomplete,
	);
	menu.item(
		PopupMenuItem::new(t!("common.open_folder")).on_click(move |_, _, _| open_folder(&path)),
	)
	.separator()
	.item(
		PopupMenuItem::new(t!("common.delete")).on_click(move |_, window, cx| {
			ask_delete(&engine, &name, size, incomplete, window, cx)
		}),
	)
}

impl Render for DownloadsView {
	fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		if std::mem::take(&mut self.stale) {
			self.engine.send(Command::ListDownloads);
		}
		let fit = fit_columns(
			content_width(window, 0.),
			40. + COVER.0 + 16. + NAME_MIN + 16. + ACTIONS_W,
			&[(SIZE_W, 1), (DATE_W, 0)],
		);
		self.cols = [fit[0], fit[1]];
		let releases = self.releases(cx);
		let theme = cx.theme().clone();
		v_flex().size_full().child(self.header(cx)).child(
			div().flex_1().overflow_y_scrollbar().child(
				v_flex()
					.child(self.queue.clone())
					.child(
						h_flex()
							.px_5()
							.py_2()
							.gap_3()
							.child(
								div()
									.text_color(theme.muted_foreground)
									.child(t!("dl.on_disk").into_owned()),
							)
							.child(
								div()
									.min_w_0()
									.truncate()
									.text_sm()
									.text_color(theme.muted_foreground)
									.mono(cx)
									.child(self.folder.display().to_string()),
							)
							.child(div().flex_1())
							.child(
								Input::new(&self.search)
									.prefix(Icon::new(IconName::Search).small())
									.cleanable(true)
									.small()
									.w(px(240.)),
							),
					)
					.child(releases),
			),
		)
	}
}
