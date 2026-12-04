use rust_i18n::t;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme, WindowExt, h_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use quest_sideloader_core::app_update::AppRelease;

/// `on_update` runs when the user agrees to update; a release without a
/// package only offers its page.
pub fn open(
	release: AppRelease,
	on_update: impl Fn(&mut Window, &mut App) + Clone + 'static,
	window: &mut Window,
	cx: &mut App,
) {
	window.open_dialog(cx, move |dialog, window, cx| {
		let height = (window.viewport_size().height.as_f32() - 300.).clamp(160., 520.);
		let can_update = release.package.is_some();
		let notes = if release.notes.is_empty() {
			div()
				.text_color(cx.theme().muted_foreground)
				.child(t!("upd.no_notes").into_owned())
				.into_any_element()
		} else {
			div()
				.max_h(px(height))
				.overflow_y_scrollbar()
				.pr_4()
				.child(TextView::markdown("update-notes", release.notes.clone()).selectable(true))
				.into_any_element()
		};
		let url = release.url.clone();
		let page = Button::new("update-page")
			.label(t!("upd.page"))
			.tooltip(t!("upd.hint"))
			.on_click(move |_, _, cx| cx.open_url(&url));
		let on_update = on_update.clone();
		dialog
			.title(t!("upd.available", version = release.version).into_owned())
			.w(px(600.))
			.child(notes)
			.footer(
				h_flex()
					.w_full()
					.gap_2()
					.child(if can_update {
						page.ghost()
					} else {
						page.primary()
					})
					.child(div().flex_1())
					.child(
						Button::new("update-later")
							.label(t!("upd.restart_later"))
							.outline()
							.on_click(|_, window, cx| window.close_dialog(cx)),
					)
					.when(can_update, |row| {
						row.child(
							Button::new("update-install")
								.label(t!("upd.install", version = release.version))
								.tooltip(t!("upd.install_hint"))
								.primary()
								.on_click(move |_, window, cx| {
									window.close_dialog(cx);
									on_update(window, cx);
								}),
						)
					}),
			)
	});
}
