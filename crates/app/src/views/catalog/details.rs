use super::*;

impl CatalogView {
	pub(super) fn details(&self, index: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
		let catalog = self.catalog.clone()?;
		let game = catalog.games.get(index)?.clone();
		let theme = cx.theme().clone();
		let status = self.installed.as_ref().map(|apps| apps.status(&game));
		let rank = self.ranks.get(index).copied().flatten();

		let info = self
			.info
			.as_ref()
			.filter(|(package, _)| *package == game.package)
			.map(|(_, info)| info.clone())
			.unwrap_or_default();

		let mut warnings = Vec::new();
		if let Some(apps) = &self.installed
			&& let Some((needed, free)) = short_of_space(&game, apps)
		{
			warnings.push(
				t!(
					"lib.low_space",
					needed = format_bytes(needed),
					free = format_bytes(free)
				)
				.into_owned(),
			);
		}
		// The archive and the unpacked release are on disk together for a while.
		if let (Some(free), Some(mb)) = (self.pc_free, game.size_mb) {
			let needed = (mb * 2.0 * 1024.0 * 1024.0) as u64;
			if needed > free {
				warnings.push(
					t!(
						"lib.low_pc_space",
						needed = format_bytes(needed),
						free = format_bytes(free)
					)
					.into_owned(),
				);
			}
		}

		let mut facts: Vec<(String, String, bool)> = vec![
			(t!("lib.release").into(), game.release_name.clone(), false),
			(t!("lib.package").into(), game.package.clone(), true),
			(
				t!("lib.col_version").into(),
				game.version_code.map(|v| v.to_string()).unwrap_or_default(),
				false,
			),
			(t!("lib.col_size").into(), size_text(&game), false),
			(
				t!("lib.col_updated").into(),
				mirror_time(&game.last_updated),
				false,
			),
			(t!("lib.col_popularity").into(), rank_text(rank), false),
		];
		if let Some(rating) = info.rating {
			facts.push((
				t!("lib.rating").into(),
				rating_text(rating, info.rating_count),
				false,
			));
		}
		if !info.genres.is_empty() {
			facts.push((t!("lib.genres").into(), info.genres.join(", "), false));
		}
		if let Some(apps) = &self.installed
			&& let Some(Some(version)) = apps.versions.get(&game.package)
		{
			let mut text = version.to_string();
			if let Some(at) = apps.installed_at.get(&game.package) {
				text.push_str(&format!(", {}", format_date(*at)));
			}
			facts.push((t!("lib.col_installed").into(), text, false));
			if let Some(latest) = game.version_code.filter(|&latest| latest > *version) {
				let text = if apps.held.contains(&game.package) {
					t!("lib.update_held_value", have = version, latest = latest).into_owned()
				} else {
					format!("{version} -> {latest}")
				};
				facts.push((t!("lib.update").into(), text, false));
			}
		}
		let held = self
			.installed
			.as_ref()
			.filter(|apps| apps.versions.contains_key(&game.package))
			.map(|apps| apps.held.contains(&game.package));

		let install_tip = match &self.installed {
			Some(apps) => t!("lib.installs_on", name = apps.device_name),
			None => t!("lib.connect_install"),
		};
		let note = catalog.note(&game.release_name);
		let page = self.mirror.as_ref().and_then(|m| m.game_page(&game));
		let (store_label, store) = match info.store_url() {
			Some(url) => (t!("lib.meta_page"), url),
			None => (t!("lib.meta_search"), meta_search_url(&game.name)),
		};
		let thumb_w = self.details_width - 32.;
		Some(
			v_flex()
				.relative()
				.w(px(self.details_width))
				.flex_shrink_0()
				.child(edge_handle(
					"details-edge",
					Axis::Horizontal,
					HandleEdge::Leading,
				))
				.h_full()
				.border_t_1()
				.border_l_1()
				.rounded_tl(theme.radius_lg)
				.border_color(theme.border)
				.bg(theme.sidebar)
				.child(
					h_flex()
						.px_4()
						.pt_4()
						.gap_2()
						.child(
							div()
								.flex_1()
								.min_w_0()
								.text_lg()
								.font_semibold()
								.child(game.name.clone()),
						)
						.child({
							let favorite = self.favorites.contains(&game.package);
							let package = game.package.clone();
							Button::new("favorite")
								.icon(Icon::new(if favorite {
									IconName::StarFill
								} else {
									IconName::Star
								}))
								.ghost()
								.xsmall()
								.tooltip(if favorite {
									t!("lib.unfavorite")
								} else {
									t!("lib.favorite")
								})
								.on_click(cx.listener(move |this, _, _, _| {
									this.set_favorite(package.clone(), !favorite)
								}))
						})
						.child(
							Button::new("close-details")
								.icon(Icon::new(IconName::Close))
								.ghost()
								.xsmall()
								.on_click(cx.listener(|this, _, _, cx| this.select(None, cx))),
						),
				)
				.child(
					div().flex_1().overflow_y_scrollbar().child(
						v_flex()
							.p_4()
							.gap_3()
							.child(cover(&catalog, &game, (thumb_w, thumb_w * 0.5625), &theme))
							.child(
								h_flex()
									.gap_2()
									.flex_wrap()
									.child(
										Button::new("install")
											.label(install_label(status))
											.primary()
											.small()
											.disabled(self.installed.is_none())
											.tooltip(install_tip)
											.on_click(cx.listener(move |this, _, _, _| {
												this.download(index, true, true)
											})),
									)
									.child(
										Button::new("install-no-stream")
											.label(t!("lib.install_no_stream"))
											.outline()
											.small()
											.disabled(self.installed.is_none())
											.tooltip(t!("lib.install_no_stream_tip"))
											.on_click(cx.listener(move |this, _, _, _| {
												this.download(index, true, false)
											})),
									)
									.child(
										Button::new("download-only")
											.label(t!("lib.download_only"))
											.outline()
											.small()
											.on_click(cx.listener(move |this, _, _, _| {
												this.download(index, false, true)
											})),
									)
									.child({
										let hidden = self.hidden.contains(&game.package);
										let package = game.package.clone();
										Button::new("hide")
											.label(if hidden {
												t!("lib.unhide")
											} else {
												t!("lib.hide")
											})
											.ghost()
											.small()
											.tooltip(t!("lib.hide_tip"))
											.on_click(cx.listener(move |this, _, _, cx| {
												this.set_hidden(package.clone(), !hidden, cx)
											}))
									})
									.children(held.map(|held| {
										let package = game.package.clone();
										let (label, tip) = if held {
											(t!("lib.resume_updates"), t!("lib.resume_updates_tip"))
										} else {
											(t!("lib.hold_updates"), t!("lib.hold_updates_tip"))
										};
										Button::new("hold-updates")
											.label(label)
											.ghost()
											.small()
											.tooltip(tip)
											.on_click(cx.listener(move |this, _, _, _| {
												this.engine.send(Command::HoldUpdates {
													package: package.clone(),
													hold: !held,
												});
											}))
									})),
							)
							.child(
								h_flex()
									.gap_3()
									.flex_wrap()
									.children(page.map(|url| {
										web_link("mirror-page", t!("lib.mirror_page").into(), url)
									}))
									.child(web_link("meta-search", store_label.into(), store)),
							)
							.children(
								warnings.into_iter().map(|text| {
									div().text_sm().text_color(theme.warning).child(text)
								}),
							)
							.child(v_flex().gap_1().text_sm().children(facts.into_iter().map(
								|(label, value, mono)| {
									h_flex()
										.gap_3()
										.child(
											div()
												.w(px(120.))
												.flex_shrink_0()
												.text_color(theme.muted_foreground)
												.child(label),
										)
										.child(
											div().min_w_0().when(mono, |d| d.mono(cx)).child(value),
										)
								},
							)))
							.children(status.and_then(|s| {
								status_tag(s).map(|tag| {
									h_flex()
										.gap_3()
										.text_sm()
										.child(
											div()
												.w(px(120.))
												.text_color(theme.muted_foreground)
												.child(t!("lib.on_headset").into_owned()),
										)
										.child(tag)
								})
							}))
							.children(note.map(|note| {
								v_flex()
									.gap_1()
									.child(
										div()
											.text_color(theme.muted_foreground)
											.child(t!("lib.note").into_owned()),
									)
									.child(div().text_sm().child(linked_text("note", note, &theme)))
							}))
							.when(self.info_loading, |d| {
								d.child(
									div()
										.text_sm()
										.text_color(theme.muted_foreground)
										.child(t!("lib.info_loading").into_owned()),
								)
							})
							.when(!info.description.is_empty(), |d| {
								let text = info.description.clone();
								d.child(
									v_flex()
										.gap_1()
										.child(
											div()
												.text_color(theme.muted_foreground)
												.child(t!("lib.description").into_owned()),
										)
										.child(div().text_sm().child(linked_text(
											"description",
											text,
											&theme,
										))),
								)
							})
							.when(!info.screenshots.is_empty(), |d| {
								d.child(screenshots(&game, &info.screenshots, thumb_w))
							}),
					),
				)
				.into_any_element(),
		)
	}
}
