//! Text editor for a game's own files, shown in place of the app list.

use rust_i18n::t;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, IconName, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use quest_sideloader_core::save_edit::SaveFile;
use quest_sideloader_core::{AppInfo, Command, Engine, format_bytes};

use crate::icons::AppIcon;
use crate::theme::Mono;
use crate::widgets::centered;

pub enum SaveEditorEvent {
	Close,
}

pub struct SaveEditor {
	engine: Rc<Engine>,
	serial: String,
	app: AppInfo,
	files: Option<Result<Vec<SaveFile>, String>>,
	open: Option<String>,
	/// What the headset has, to tell whether there is anything to save.
	loaded: Option<Result<String, String>>,
	saving: bool,
	editor: Entity<EditorState>,
}

impl EventEmitter<SaveEditorEvent> for SaveEditor {}

impl SaveEditor {
	pub fn new(
		engine: Rc<Engine>,
		serial: String,
		app: AppInfo,
		window: &mut Window,
		cx: &mut Context<Self>,
	) -> Self {
		let editor = cx.new(|cx| EditorState::new(window, cx).line_number(true));
		let mut this = Self {
			engine,
			serial,
			app,
			files: None,
			open: None,
			loaded: None,
			saving: false,
			editor,
		};
		this.reload_list();
		this
	}

	pub fn package(&self) -> &str {
		&self.app.package
	}

	fn reload_list(&mut self) {
		self.files = None;
		self.engine.send(Command::ListSaveFiles {
			serial: self.serial.clone(),
			package: self.app.package.clone(),
		});
	}

	pub fn set_files(&mut self, result: Result<Vec<SaveFile>, String>, cx: &mut Context<Self>) {
		self.files = Some(result);
		cx.notify();
	}

	fn open(&mut self, path: String, cx: &mut Context<Self>) {
		self.open = Some(path.clone());
		self.loaded = None;
		self.engine.send(Command::ReadSaveFile {
			serial: self.serial.clone(),
			package: self.app.package.clone(),
			path,
		});
		cx.notify();
	}

	pub fn set_text(
		&mut self,
		path: &str,
		result: Result<String, String>,
		window: &mut Window,
		cx: &mut Context<Self>,
	) {
		if self.open.as_deref() != Some(path) {
			return;
		}
		if let Ok(text) = &result {
			let text = text.clone();
			self.editor
				.update(cx, |e, cx| e.set_value(text, window, cx));
		}
		self.loaded = Some(result);
		cx.notify();
	}

	pub fn written(&mut self, path: &str, ok: bool, cx: &mut Context<Self>) {
		if self.open.as_deref() != Some(path) {
			return;
		}
		self.saving = false;
		if ok {
			let text = self.editor.read(cx).value().to_string();
			self.loaded = Some(Ok(text));
		}
		cx.notify();
	}

	fn changed(&self, cx: &App) -> bool {
		match &self.loaded {
			Some(Ok(text)) => self.editor.read(cx).value().as_ref() != text.as_str(),
			_ => false,
		}
	}

	fn save(&mut self, cx: &mut Context<Self>) {
		let Some(path) = self.open.clone() else {
			return;
		};
		self.saving = true;
		self.engine.send(Command::WriteSaveFile {
			serial: self.serial.clone(),
			app: self.app.clone(),
			path,
			text: self.editor.read(cx).value().to_string(),
		});
		cx.notify();
	}

	fn file_list(&self, cx: &mut Context<Self>) -> AnyElement {
		let theme = cx.theme().clone();
		let files = match &self.files {
			None => return centered(t!("edit.loading").into_owned(), cx),
			Some(Err(e)) => return centered(e.clone(), cx),
			Some(Ok(files)) if files.is_empty() => {
				return centered(t!("edit.no_files").into_owned(), cx);
			}
			Some(Ok(files)) => files.clone(),
		};
		let package = self.app.package.clone();
		v_flex()
			.children(files.into_iter().enumerate().map(|(ix, file)| {
				let selected = self.open.as_deref() == Some(file.path.as_str());
				let path = file.path.clone();
				h_flex()
					.id(("save-file", ix))
					.px_3()
					.py_1()
					.gap_2()
					.rounded(theme.radius)
					.cursor_pointer()
					.when(selected, |d| d.bg(theme.list_active))
					.hover(|s| s.bg(theme.list_hover))
					.on_click(cx.listener(move |this, _, _, cx| this.open(path.clone(), cx)))
					.child(
						div()
							.flex_1()
							.min_w_0()
							.truncate()
							.text_sm()
							.mono(cx)
							.child(file.short(&package).to_owned()),
					)
					.child(
						div()
							.flex_shrink_0()
							.text_xs()
							.text_color(theme.muted_foreground)
							.child(format_bytes(file.size)),
					)
			}))
			.into_any_element()
	}
}

impl Render for SaveEditor {
	fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		let theme = cx.theme().clone();
		let changed = self.changed(cx);
		let body = match (&self.open, &self.loaded) {
			(None, _) => centered(t!("edit.pick").into_owned(), cx),
			(Some(_), None) => centered(t!("edit.loading").into_owned(), cx),
			(Some(_), Some(Err(e))) => centered(e.clone(), cx),
			(Some(_), Some(Ok(_))) => Editor::new(&self.editor).h_full().into_any_element(),
		};
		let toolbar = h_flex()
			.px_5()
			.py_3()
			.gap_3()
			.child(
				Button::new("edit-back")
					.icon(Icon::new(IconName::ChevronLeft))
					.label(t!("edit.back"))
					.ghost()
					.small()
					.on_click(cx.listener(|_, _, _, cx| cx.emit(SaveEditorEvent::Close))),
			)
			.child(
				div()
					.flex_1()
					.min_w_0()
					.truncate()
					.child(t!("edit.title", name = self.app.name).into_owned()),
			)
			.child(
				Button::new("edit-reload")
					.icon(Icon::from(AppIcon::Refresh))
					.ghost()
					.small()
					.tooltip(t!("edit.reload"))
					.on_click(cx.listener(|this, _, _, cx| {
						this.reload_list();
						if let Some(path) = this.open.clone() {
							this.open(path, cx);
						}
						cx.notify();
					})),
			)
			.child(
				Button::new("edit-save")
					.label(t!("edit.save"))
					.primary()
					.small()
					.loading(self.saving)
					.disabled(!changed || self.saving)
					.tooltip(t!("edit.save_hint"))
					.on_click(cx.listener(|this, _, _, cx| this.save(cx))),
			);
		v_flex().size_full().child(toolbar).child(
			h_flex()
				.flex_1()
				.min_h_0()
				.items_start()
				.border_t_1()
				.border_color(theme.border)
				.child(
					div()
						.w(px(320.))
						.h_full()
						.flex_shrink_0()
						.p_2()
						.border_r_1()
						.border_color(theme.border)
						.overflow_y_scrollbar()
						.child(self.file_list(cx)),
				)
				.child(div().flex_1().min_w_0().h_full().child(body)),
		)
	}
}
