//! What the Meta store says about a game: description, rating, genres and
//! screenshots. vrSrc's site knows the store ID and the full description, the
//! store page has the rest.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use reqwest::Url;
use reqwest::header::ACCEPT_LANGUAGE;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const LOOKUP: &str = "https://vrsrc.fyi/api/games/lookup";
const INFO_FILE: &str = "info.json";
const FRESH_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const KEEP_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// So scrolling through the list with the arrow keys sends nothing.
const SETTLE: Duration = Duration::from_millis(400);
/// The store lists the cover in three shapes before the screenshots.
const COVERS: usize = 3;
const MAX_SCREENSHOTS: usize = 6;
const MAX_TEXT: usize = 5 * 1024 * 1024;
const MAX_IMAGE: usize = 10 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GameInfo {
	pub app_id: Option<String>,
	pub description: String,
	pub rating: Option<f64>,
	pub rating_count: Option<u64>,
	pub genres: Vec<String>,
	/// Files in the cache.
	pub screenshots: Vec<PathBuf>,
}

impl GameInfo {
	pub fn store_url(&self) -> Option<String> {
		self.app_id.as_deref().map(store_url)
	}
}

#[derive(Serialize, Deserialize)]
struct Cached {
	/// Genres come translated, so another language needs a new answer.
	language: String,
	info: GameInfo,
}

fn store_url(app_id: &str) -> String {
	format!("https://www.meta.com/experiences/{app_id}/")
}

/// Answers from the cache in `root` while it's fresh, and with an old answer if
/// the sites don't respond. `partial` gets the texts before the screenshots.
pub async fn game_info(
	root: &Path,
	package: &str,
	language: &str,
	partial: impl Fn(GameInfo),
) -> Result<GameInfo, String> {
	if !is_file_name(package) {
		return Err(format!("not a package name: {package}"));
	}
	let dir = root.join(package);
	let cached = read_cache(&dir).await;
	if let Some((cached, age)) = &cached
		&& *age < FRESH_FOR
		&& cached.language == language
	{
		return Ok(cached.info.clone());
	}
	tokio::time::sleep(SETTLE).await;
	match fetch(&dir, package, language, partial).await {
		Ok(info) => Ok(info),
		Err(e) => match cached {
			Some((cached, _)) => {
				tracing::debug!("using the old store info for {package}: {e}");
				Ok(cached.info)
			}
			None => Err(e),
		},
	}
}

async fn fetch(
	dir: &Path,
	package: &str,
	language: &str,
	partial: impl Fn(GameInfo),
) -> Result<GameInfo, String> {
	let client = crate::platform_tools::http_client()?;
	let mut url = Url::parse(LOOKUP).map_err(|e| e.to_string())?;
	url.query_pairs_mut().append_pair("packagename", package);
	let answer = get(&client, url, language, MAX_TEXT).await?;
	let (mut info, mut complete) = (parse_lookup(&answer)?, true);
	let mut images = Vec::new();
	if let Some(page) = info.store_url() {
		let page = Url::parse(&page).map_err(|e| e.to_string())?;
		let html = get(&client, page, language, MAX_TEXT).await;
		match html.map(|html| add_store_page(&mut info, &String::from_utf8_lossy(&html))) {
			Ok(Some(found)) => images = found,
			// Some pages never have it, so the answer is still complete.
			Ok(None) => tracing::debug!("no app data on the store page of {package}"),
			Err(e) => {
				tracing::debug!("no store page for {package}: {e}");
				complete = false;
			}
		}
	}
	partial(info.clone());

	tokio::fs::create_dir_all(dir)
		.await
		.map_err(|e| e.to_string())?;
	let files = futures_util::future::join_all(
		images
			.into_iter()
			.map(|(name, url)| save_image(&client, dir.join(name), url)),
	)
	.await;
	for file in files {
		match file {
			Ok(path) => info.screenshots.push(path),
			Err(e) => {
				tracing::debug!("a screenshot of {package} is missing: {e}");
				complete = false;
			}
		}
	}
	// An answer with gaps isn't kept, so the next look tries again.
	if complete {
		write_cache(dir, language, &info).await?;
	}
	Ok(info)
}

async fn get(
	client: &reqwest::Client,
	url: Url,
	language: &str,
	limit: usize,
) -> Result<Vec<u8>, String> {
	let mut response = client
		.get(url)
		.header(ACCEPT_LANGUAGE, language)
		.timeout(Duration::from_secs(30))
		.send()
		.await
		.and_then(|r| r.error_for_status())
		.map_err(|e| e.to_string())?;
	let mut body = Vec::new();
	while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
		if body.len() + chunk.len() > limit {
			return Err("the answer is too big".into());
		}
		body.extend_from_slice(&chunk);
	}
	Ok(body)
}

fn parse_lookup(json: &[u8]) -> Result<GameInfo, String> {
	#[derive(Deserialize)]
	struct Lookup {
		appid: Option<Value>,
		description: Option<String>,
		/// Comes as text: `"3.85"`.
		store_rating: Option<Value>,
		genre_names: Option<Vec<String>>,
	}
	let lookup: Lookup = serde_json::from_slice(json).map_err(|e| e.to_string())?;
	let app_id = match lookup.appid {
		Some(Value::String(id)) => Some(id),
		Some(Value::Number(id)) => Some(id.to_string()),
		_ => None,
	};
	Ok(GameInfo {
		app_id: app_id.filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())),
		description: plain_text(&lookup.description.unwrap_or_default()),
		rating: lookup.store_rating.and_then(number).filter(|r| *r > 0.0),
		rating_count: None,
		genres: lookup
			.genre_names
			.unwrap_or_default()
			.iter()
			.map(|genre| genre_name(genre))
			.collect(),
		screenshots: Vec::new(),
	})
}

fn number(value: Value) -> Option<f64> {
	match value {
		Value::String(text) => text.trim().parse().ok(),
		other => other.as_f64(),
	}
}

/// Some games have codes instead of names: `ART_CREATIVITY` -> `Art creativity`.
fn genre_name(genre: &str) -> String {
	let code = genre.contains('_') || genre.len() > 3;
	if !code || genre.chars().any(char::is_lowercase) {
		return genre.to_owned();
	}
	let text = genre.replace('_', " ").to_lowercase();
	let mut chars = text.chars();
	chars.next().map_or_else(String::new, |first| {
		first.to_uppercase().chain(chars).collect()
	})
}

/// The descriptions are light Markdown: bold text and headings.
fn plain_text(text: &str) -> String {
	let lines: Vec<String> = text
		.lines()
		.map(|line| {
			let line = line.trim();
			let heading = line.trim_start_matches('#');
			let line = if heading.starts_with(' ') {
				heading
			} else {
				line
			};
			line.replace("**", "").trim().to_owned()
		})
		.collect();
	lines.join("\n").trim().to_owned()
}

/// Fills in what the page's JSON-LD block has and returns the screenshots to
/// download, as file names and addresses. `None` if the app isn't there.
fn add_store_page(info: &mut GameInfo, html: &str) -> Option<Vec<(String, Url)>> {
	let app = json_ld(html).into_iter().find(|node| {
		has_type(node, "SoftwareApplication") && node["sku"].as_str() == info.app_id.as_deref()
	})?;
	if info.description.is_empty() {
		info.description = plain_text(app["description"].as_str().unwrap_or_default());
	}
	let rating = &app["aggregateRating"];
	info.rating = rating["ratingValue"].as_f64().or(info.rating);
	info.rating_count = rating["ratingCount"].as_u64();
	let genres: Vec<String> = app["applicationSubCategory"]
		.as_array()
		.into_iter()
		.flatten()
		.filter_map(|g| g.as_str().map(str::to_owned))
		.collect();
	if !genres.is_empty() {
		info.genres = genres;
	}
	let images = app["image"].as_array().map_or(&[][..], Vec::as_slice);
	Some(
		images
			.iter()
			.skip(COVERS)
			.filter_map(|image| image_file(image["@id"].as_str()?))
			.take(MAX_SCREENSHOTS)
			.collect(),
	)
}

fn json_ld(html: &str) -> Vec<Value> {
	let mut nodes = Vec::new();
	for script in html.split("<script").skip(1) {
		let Some((tag, rest)) = script.split_once('>') else {
			continue;
		};
		if !tag.contains("application/ld+json") {
			continue;
		}
		let body = rest.split("</script").next().unwrap_or_default();
		match serde_json::from_str(body) {
			Ok(Value::Array(list)) => nodes.extend(list),
			Ok(Value::Object(mut root)) => match root.remove("@graph") {
				Some(Value::Array(list)) => nodes.extend(list),
				_ => nodes.push(Value::Object(root)),
			},
			_ => {}
		}
	}
	nodes
}

fn has_type(node: &Value, wanted: &str) -> bool {
	match &node["@type"] {
		Value::String(name) => name == wanted,
		Value::Array(names) => names.iter().any(|name| name == wanted),
		_ => false,
	}
}

/// Only pictures from Meta's own servers.
fn image_file(address: &str) -> Option<(String, Url)> {
	let url = Url::parse(address).ok()?;
	let host = url.host_str()?;
	let known = [".oculuscdn.com", ".fbcdn.net"]
		.iter()
		.any(|domain| host.ends_with(domain));
	let name = url.path_segments()?.next_back()?.to_owned();
	let picture = [".webp", ".jpg", ".png"].iter().any(|e| name.ends_with(e));
	(url.scheme() == "https" && known && picture && is_file_name(&name)).then_some((name, url))
}

/// Names from the mirror and the store end up in paths.
fn is_file_name(name: &str) -> bool {
	!name.is_empty()
		&& !name.starts_with('.')
		&& name
			.bytes()
			.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

async fn save_image(client: &reqwest::Client, path: PathBuf, url: Url) -> Result<PathBuf, String> {
	if tokio::fs::try_exists(&path).await.unwrap_or(false) {
		return Ok(path);
	}
	let bytes = get(client, url, "*", MAX_IMAGE).await?;
	write_file(&path, &bytes).await?;
	Ok(path)
}

/// Through a temporary file: the request is dropped when another game is opened.
async fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
	let mut part = path.as_os_str().to_owned();
	part.push(".part");
	tokio::fs::write(&part, bytes)
		.await
		.map_err(|e| e.to_string())?;
	tokio::fs::rename(&part, path)
		.await
		.map_err(|e| e.to_string())
}

async fn read_cache(dir: &Path) -> Option<(Cached, Duration)> {
	let path = dir.join(INFO_FILE);
	let mut cached: Cached = serde_json::from_slice(&tokio::fs::read(&path).await.ok()?).ok()?;
	let modified = tokio::fs::metadata(&path).await.ok()?.modified().ok()?;
	// Only names are stored, so a portable folder can move.
	cached.info.screenshots = cached
		.info
		.screenshots
		.iter()
		.filter_map(|name| Some(dir.join(name.file_name()?)))
		.filter(|path| path.is_file())
		.collect();
	let age = SystemTime::now()
		.duration_since(modified)
		.unwrap_or_default();
	Some((cached, age))
}

async fn write_cache(dir: &Path, language: &str, info: &GameInfo) -> Result<(), String> {
	let mut info = info.clone();
	info.screenshots = info
		.screenshots
		.iter()
		.filter_map(|path| path.file_name().map(PathBuf::from))
		.collect();
	let kept: HashSet<PathBuf> = info.screenshots.iter().cloned().collect();
	let cached = Cached {
		language: language.to_owned(),
		info,
	};
	let json = serde_json::to_vec(&cached).map_err(|e| e.to_string())?;
	write_file(&dir.join(INFO_FILE), &json).await?;
	if let Ok(mut entries) = tokio::fs::read_dir(dir).await {
		while let Ok(Some(entry)) = entries.next_entry().await {
			let name = PathBuf::from(entry.file_name());
			if name != Path::new(INFO_FILE) && !kept.contains(&name) {
				let _ = tokio::fs::remove_file(entry.path()).await;
			}
		}
	}
	Ok(())
}

/// Removes games nobody has looked at for a while; each takes about a megabyte.
pub fn prune_game_info(root: &Path) {
	let Ok(entries) = std::fs::read_dir(root) else {
		return;
	};
	for entry in entries.flatten() {
		let dir = entry.path();
		let modified = std::fs::metadata(dir.join(INFO_FILE))
			.or_else(|_| entry.metadata())
			.and_then(|m| m.modified());
		let old = modified.is_ok_and(|at| at.elapsed().is_ok_and(|age| age > KEEP_FOR));
		if old && let Err(e) = std::fs::remove_dir_all(&dir) {
			tracing::debug!("could not remove {}: {e}", dir.display());
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn lookup_answers() {
		let info = parse_lookup(
			br###"{"appid":"123","description":"## Hi\n**Bold** text #1","store_rating":"4.5",
			"genre_names":["Arcade","ART_CREATIVITY","MUSIC","RPG"],"extra":1}"###,
		)
		.unwrap();
		assert_eq!(info.app_id.as_deref(), Some("123"));
		assert_eq!(info.description, "Hi\nBold text #1");
		assert_eq!(info.rating, Some(4.5));
		assert_eq!(info.genres, ["Arcade", "Art creativity", "Music", "RPG"]);

		let unknown = parse_lookup(br#"{"appid":null,"description":null}"#).unwrap();
		assert_eq!(unknown, GameInfo::default());
		let odd = parse_lookup(br#"{"appid":"../x","store_rating":3}"#).unwrap();
		assert_eq!((odd.app_id, odd.rating), (None, Some(3.0)));
	}

	#[test]
	fn store_page() {
		let image = |n: u8| format!(r#"{{"@id":"https://a.oculuscdn.com/v/{n}_n.webp?oh=1"}}"#);
		let images: Vec<String> = (1..=5).map(image).collect();
		let html = format!(
			r#"<script>1</script><script type="application/ld+json" nonce="x">{{"@graph":[
			{{"@type":"WebSite"}},
			{{"@type":["SoftwareApplication","Product"],"sku":"123","description":"Short",
			"applicationSubCategory":["Action"],"image":[{}],
			"aggregateRating":{{"ratingValue":4.9,"ratingCount":83}}}}]}}</script>"#,
			images.join(",")
		);
		let mut info = GameInfo {
			app_id: Some("123".into()),
			description: "Long".into(),
			..GameInfo::default()
		};
		let found = add_store_page(&mut info, &html).unwrap();
		let names: Vec<&str> = found.iter().map(|(name, _)| name.as_str()).collect();
		assert_eq!(names, ["4_n.webp", "5_n.webp"], "covers are skipped");
		assert_eq!(info.description, "Long");
		assert_eq!((info.rating, info.rating_count), (Some(4.9), Some(83)));
		assert_eq!(info.genres, ["Action"]);

		info.app_id = Some("456".into());
		assert!(add_store_page(&mut info, &html).is_none());
	}

	#[test]
	fn pictures_come_from_meta_only() {
		assert!(image_file("https://x.oculuscdn.com/v/a.webp?x=1").is_some());
		assert!(image_file("http://x.oculuscdn.com/v/a.webp").is_none());
		assert!(image_file("https://oculuscdn.com.example/a.webp").is_none());
		assert!(image_file("https://x.oculuscdn.com/v/a.html").is_none());
	}

	#[tokio::test]
	async fn answers_from_the_cache() {
		let root = tempfile::tempdir().unwrap();
		let dir = root.path().join("com.a");
		std::fs::create_dir_all(&dir).unwrap();
		std::fs::write(dir.join("a.webp"), b"x").unwrap();
		std::fs::write(dir.join("old.webp"), b"x").unwrap();
		let info = GameInfo {
			description: "Text".into(),
			screenshots: vec![dir.join("a.webp")],
			..GameInfo::default()
		};
		write_cache(&dir, "en", &info).await.unwrap();
		assert!(!dir.join("old.webp").exists());
		let read = game_info(root.path(), "com.a", "en", |_| {}).await;
		assert_eq!(read, Ok(info));
		assert!(game_info(root.path(), "../x", "en", |_| {}).await.is_err());
	}
}
