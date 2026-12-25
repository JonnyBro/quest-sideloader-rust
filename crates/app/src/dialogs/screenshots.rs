use std::path::PathBuf;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Icon, IconName, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use rust_i18n::t;

/// Room for the dialog's own padding, title and the row under the picture.
const AROUND: (f32, f32) = (48., 170.);

/// Shows the screenshots of a game one at a time; the arrow keys switch them.
pub struct ScreenshotViewer {
	files: Vec<PathBuf>,
	current: usize,
	focus: FocusHandle,
}

impl ScreenshotViewer {
	pub fn open(
		title: String,
		files: Vec<PathBuf>,
		current: usize,
		window: &mut Window,
		cx: &mut App,
	) {
		let focus = cx.focus_handle();
		let viewer = cx.new(|_| Self {
			files,
			current,
			focus: focus.clone(),
		});
		window.open_dialog(cx, move |dialog, window, _| {
			dialog
				.title(title.clone())
				.centered()
				.w(picture_size(window).width + px(AROUND.0))
				.child(viewer.clone())
		});
		// The dialog takes the focus when it opens, and the arrows need it here.
		focus.focus(window, cx);
	}

	fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
		let count = self.files.len();
		if count > 0 {
			let by = if forward { 1 } else { count - 1 };
			self.current = (self.current + by) % count;
			cx.notify();
		}
	}
}

/// The biggest 16:9 picture that fits the window.
fn picture_size(window: &Window) -> Size<Pixels> {
	let view = window.viewport_size();
	let width = (view.width * 0.95 - px(AROUND.0))
		.min((view.height * 0.95 - px(AROUND.1)) * (16. / 9.))
		.max(px(240.));
	size(width, width * (9. / 16.))
}

impl Render for ScreenshotViewer {
	fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		let picture = picture_size(window);
		let arrow = |id: &'static str, icon: IconName, tip: String, forward: bool| {
			Button::new(id)
				.icon(Icon::new(icon))
				.ghost()
				.tooltip(tip)
				.on_click(cx.listener(move |this, _, _, cx| this.step(forward, cx)))
		};
		v_flex()
			.track_focus(&self.focus)
			.on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
				match event.keystroke.key.as_str() {
					"left" => this.step(false, cx),
					"right" => this.step(true, cx),
					_ => return,
				}
				cx.stop_propagation();
			}))
			.image_cache(retain_all("screenshot-viewer"))
			.gap_2()
			.items_center()
			.children(self.files.get(self.current).map(|path| {
				img(path.clone())
					.w(picture.width)
					.h(picture.height)
					.rounded(px(6.))
					.object_fit(ObjectFit::Contain)
			}))
			.when(self.files.len() > 1, |d| {
				d.child(
					h_flex()
						.gap_3()
						.child(arrow(
							"previous-screenshot",
							IconName::ChevronLeft,
							t!("lib.previous_screenshot").into(),
							false,
						))
						.child(
							div()
								.text_sm()
								.text_color(cx.theme().muted_foreground)
								.child(format!("{} / {}", self.current + 1, self.files.len())),
						)
						.child(arrow(
							"next-screenshot",
							IconName::ChevronRight,
							t!("lib.next_screenshot").into(),
							true,
						)),
				)
			})
	}
}
