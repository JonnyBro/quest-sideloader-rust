//! Text editor for files on the headset: a game's own files, shown in place of
//! the app list, or any one file from the file manager.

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

pub enum TextEditorEvent {
	Close,
}

pub struct TextEditor {
	engine: Rc<Engine>,
	serial: String,
	/// The game whose files are listed; `None` edits the one open file.
	app: Option<AppInfo>,
	files: Option<Result<Vec<SaveFile>, String>>,
	open: Option<String>,
	/// What the headset has, to tell whether there is anything to save.
	loaded: Option<Result<String, String>>,
	saving: bool,
	editor: Entity<EditorState>,
}

impl EventEmitter<TextEditorEvent> for TextEditor {}

impl TextEditor {
	pub fn game(
		engine: Rc<Engine>,
		serial: String,
		app: AppInfo,
		window: &mut Window,
		cx: &mut Context<Self>,
	) -> Self {
		let mut this = Self::empty(engine, serial, Some(app), window, cx);
		this.reload_list();
		this
	}

	pub fn file(
		engine: Rc<Engine>,
		serial: String,
		path: String,
		window: &mut Window,
		cx: &mut Context<Self>,
	) -> Self {
		let mut this = Self::empty(engine, serial, None, window, cx);
		this.open(path, cx);
		this
	}

	fn empty(
		engine: Rc<Engine>,
		serial: String,
		app: Option<AppInfo>,
		window: &mut Window,
		cx: &mut Context<Self>,
	) -> Self {
		Self {
			engine,
			serial,
			app,
			files: None,
			open: None,
			loaded: None,
			saving: false,
			editor: cx.new(|cx| EditorState::new(window, cx).line_number(true)),
		}
	}

	pub fn package(&self) -> Option<&str> {
		self.app.as_ref().map(|a| a.package.as_str())
	}

	fn reload_list(&mut self) {
		let Some(app) = &self.app else {
			return;
		};
		self.files = None;
		self.engine.send(Command::ListSaveFiles {
			serial: self.serial.clone(),
			package: app.package.clone(),
		});
	}

	pub fn set_files(&mut self, result: Result<Vec<SaveFile>, String>, cx: &mut Context<Self>) {
		self.files = Some(result);
		cx.notify();
	}

	fn open(&mut self, path: String, cx: &mut Context<Self>) {
		self.open = Some(path.clone());
		self.loaded = None;
		let serial = self.serial.clone();
		self.engine.send(match &self.app {
			Some(app) => Command::ReadSaveFile {
				serial,
				package: app.package.clone(),
				path,
			},
			None => Command::ReadTextFile { serial, path },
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
			let (text, language) = (text.clone(), language(path, text));
			self.editor.update(cx, |e, cx| {
				e.set_highlighter(language, cx);
				e.set_value(text, window, cx);
			});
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
		let (serial, text) = (
			self.serial.clone(),
			self.editor.read(cx).value().to_string(),
		);
		self.engine.send(match &self.app {
			Some(app) => Command::WriteSaveFile {
				serial,
				app: app.clone(),
				path,
				text,
			},
			None => Command::WriteTextFile { serial, path, text },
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
		let package = self.package().unwrap_or_default().to_owned();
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

impl Render for TextEditor {
	fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		let theme = cx.theme().clone();
		let changed = self.changed(cx);
		let body = match (&self.open, &self.loaded) {
			(None, _) => centered(t!("edit.pick").into_owned(), cx),
			(Some(_), None) => centered(t!("edit.loading").into_owned(), cx),
			(Some(_), Some(Err(e))) => centered(e.clone(), cx),
			(Some(_), Some(Ok(_))) => Editor::new(&self.editor).h_full().into_any_element(),
		};
		let (back, title, hint) = match &self.app {
			Some(app) => (
				t!("edit.back"),
				t!("edit.title", name = app.name).into_owned(),
				t!("edit.save_hint"),
			),
			None => (
				t!("edit.back_files"),
				self.open.clone().unwrap_or_default(),
				t!("edit.save_file_hint"),
			),
		};
		let toolbar = h_flex()
			.px_5()
			.py_3()
			.gap_3()
			.child(
				Button::new("edit-back")
					.icon(Icon::new(IconName::ChevronLeft))
					.label(back)
					.ghost()
					.small()
					.on_click(cx.listener(|_, _, _, cx| cx.emit(TextEditorEvent::Close))),
			)
			.child(
				div()
					.flex_1()
					.min_w_0()
					.truncate()
					.when(self.app.is_none(), |d| d.mono(cx))
					.child(title),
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
					.tooltip(hint)
					.on_click(cx.listener(|this, _, _, cx| this.save(cx))),
			);
		let list = self.app.is_some().then(|| {
			div()
				.w(px(320.))
				.h_full()
				.flex_shrink_0()
				.p_2()
				.border_r_1()
				.border_color(theme.border)
				.overflow_y_scrollbar()
				.child(self.file_list(cx))
		});
		v_flex().size_full().child(toolbar).child(
			h_flex()
				.flex_1()
				.min_h_0()
				.items_start()
				.border_t_1()
				.border_color(theme.border)
				.children(list)
				.child(div().flex_1().min_w_0().h_full().child(body)),
		)
	}
}

/// The highlighter for a file: by its extension, or by how it starts for the
/// `.dat` and `.sav` files games name as they like.
fn language(path: &str, text: &str) -> &'static str {
	let extension = path
		.rsplit_once('.')
		.map(|(_, e)| e.to_ascii_lowercase())
		.unwrap_or_default();
	match extension.as_str() {
		"json" => "json",
		// The HTML grammar reads XML well enough.
		"xml" | "html" | "plist" => "html",
		"yaml" | "yml" => "yaml",
		"lua" => "lua",
		"toml" | "ini" | "cfg" | "conf" | "config" | "properties" => "toml",
		_ => match text.trim_start().chars().next() {
			Some('{' | '[') => "json",
			Some('<') => "html",
			_ => "text",
		},
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use ::core::prelude::v1::test;

	#[test]
	fn picks_highlighter() {
		assert_eq!(language("/a/b/prefs.xml", ""), "html");
		assert_eq!(language("/a/PlayerData.dat", "  {\"a\":1}"), "json");
		assert_eq!(language("/a/save.sav", "\u{1}bin"), "text");
		assert_eq!(language("/a/settings.INI", ""), "toml");
	}
}
