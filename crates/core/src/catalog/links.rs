//! Web links for a game: its page on the mirror's site, a store search and the
//! addresses mentioned in release notes.

use std::ops::Range;

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::Url;

use super::list::Game;
use super::mirror::Mirror;
use crate::mirror_key::is_vrsrc;

const VRSRC_PAGE: &str = "https://vrsrc.fyi/game/{package}";
const META_SEARCH: &str = "https://www.meta.com/experiences/search/";

const VALUE: &AsciiSet = &NON_ALPHANUMERIC
	.remove(b'.')
	.remove(b'-')
	.remove(b'_')
	.remove(b'~');

impl Mirror {
	/// The built-in page address, used while the mirror has none of its own.
	pub fn default_page_url(&self) -> Option<&'static str> {
		is_vrsrc(self).then_some(VRSRC_PAGE)
	}

	/// Whether the store info of its games can be looked up.
	pub fn has_game_info(&self) -> bool {
		is_vrsrc(self)
	}

	pub fn game_page(&self, game: &Game) -> Option<String> {
		let template = self
			.page_url
			.as_deref()
			.or_else(|| self.default_page_url())?;
		fill(template, &game.package, &game.release_name)
	}
}

/// Needs an `http(s)` address with `{package}` or `{release}` in it.
pub fn is_page_template(template: &str) -> bool {
	(template.contains("{package}") || template.contains("{release}"))
		&& fill(template, "a", "a").is_some()
}

fn fill(template: &str, package: &str, release: &str) -> Option<String> {
	let encode = |value: &str| utf8_percent_encode(value, VALUE).to_string();
	let url = template
		.replace("{package}", &encode(package))
		.replace("{release}", &encode(release));
	// The settings file can be edited by hand, so the scheme is checked here too.
	let parsed = Url::parse(&url).ok()?;
	matches!(parsed.scheme(), "http" | "https").then(|| parsed.into())
}

pub fn meta_search_url(name: &str) -> String {
	let mut url = Url::parse(META_SEARCH).expect("a constant address");
	url.query_pairs_mut().append_pair("q", &store_name(name));
	url.into()
}

/// Drops what mirrors add to names: `_Utility - ` in front, `(MR-Fix)` at the
/// end, and `- ` where the real name has a colon.
fn store_name(name: &str) -> String {
	let base = match name.strip_prefix('_') {
		Some(rest) => rest.split_once(" - ").map_or(rest, |(_, name)| name),
		None => name,
	};
	let mut plain = base.trim();
	while let Some(cut) = plain
		.strip_suffix(')')
		.and_then(|rest| rest.rfind('('))
		.filter(|&cut| cut > 0)
	{
		plain = plain[..cut].trim_end();
	}
	plain
		.replace("- ", " ")
		.split_whitespace()
		.collect::<Vec<_>>()
		.join(" ")
}

/// Byte ranges of the `http(s)` addresses in a text.
pub fn find_links(text: &str) -> Vec<Range<usize>> {
	let mut links = Vec::new();
	let mut from = 0;
	while let Some(at) = text[from..].find("http") {
		let start = from + at;
		let rest = &text[start..];
		if !rest.starts_with("http://") && !rest.starts_with("https://") {
			from = start + "http".len();
			continue;
		}
		let end = rest
			.find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"'))
			.unwrap_or(rest.len());
		let link = trim_link(&rest[..end]);
		if Url::parse(link).is_ok() {
			links.push(start..start + link.len());
		}
		from = start + end;
	}
	links
}

/// Punctuation after an address belongs to the sentence, and so does a closing
/// bracket that the address didn't open.
fn trim_link(mut link: &str) -> &str {
	loop {
		let shorter = link.trim_end_matches(['.', ',', ';', ':', '!', '?', '\'']);
		let shorter = match shorter.strip_suffix(')') {
			Some(rest) if shorter.matches(')').count() > shorter.matches('(').count() => rest,
			_ => shorter,
		};
		if shorter.len() == link.len() {
			return link;
		}
		link = shorter;
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::catalog::MirrorKind;

	fn mirror(base_uri: &str, page_url: Option<&str>) -> Mirror {
		Mirror {
			id: "m1".into(),
			name: "Main".into(),
			kind: MirrorKind::Http {
				base_uri: base_uri.into(),
			},
			password: String::new(),
			page_url: page_url.map(Into::into),
		}
	}

	fn game() -> Game {
		Game {
			name: "A".into(),
			release_name: "A v1+2 -X".into(),
			package: "com.a.game".into(),
			version_code: None,
			last_updated: String::new(),
			size_mb: None,
			downloads: None,
		}
	}

	#[test]
	fn game_pages() {
		let page = |base: &str, template| mirror(base, template).game_page(&game());
		assert_eq!(
			page("https://go.srcdl1.xyz/", None).as_deref(),
			Some("https://vrsrc.fyi/game/com.a.game")
		);
		assert_eq!(page("https://example.org/", None), None);
		assert_eq!(
			page("https://go.srcdl1.xyz/", Some("https://e.org/?r={release}")).as_deref(),
			Some("https://e.org/?r=A%20v1%2B2%20-X")
		);
		assert_eq!(page("https://e.org/", Some("file:///{package}")), None);
	}

	#[test]
	fn page_templates() {
		assert!(is_page_template("https://e.org/game/{package}"));
		assert!(is_page_template("http://e.org/{release}"));
		assert!(!is_page_template("https://e.org/game"));
		assert!(!is_page_template("javascript:{package}"));
		assert!(!is_page_template("{package}"));
	}

	#[test]
	fn store_names() {
		assert_eq!(store_name("_Utility - File Explorer"), "File Explorer");
		assert_eq!(
			store_name("Zombie Reality (Q3 Only) (MR-Fix)"),
			"Zombie Reality"
		);
		assert_eq!(store_name("Batman- Arkham Shadow"), "Batman Arkham Shadow");
		assert_eq!(store_name("(18+)"), "(18+)");
		assert_eq!(
			meta_search_url("Beat Saber (Multi Install)"),
			"https://www.meta.com/experiences/search/?q=Beat+Saber"
		);
	}

	#[test]
	fn links_in_text() {
		let found = |text: &str| -> Vec<String> {
			find_links(text)
				.into_iter()
				.map(|range| text[range].to_owned())
				.collect()
		};
		assert_eq!(
			found("ITCH-URL:https://a.itch.io/b\nсм. (http://c.org/d), https://e.org/f_(g)."),
			[
				"https://a.itch.io/b",
				"http://c.org/d",
				"https://e.org/f_(g)"
			]
		);
		assert!(found("http and https:// are schemes").is_empty());
	}
}
