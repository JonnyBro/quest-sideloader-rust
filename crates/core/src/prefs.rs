//! Android `shared_prefs/*.xml` as a list of typed values, for the table in
//! the file editor. Unity's PlayerPrefs live there too, with escaped names
//! and strings.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrefKind {
	String,
	Int,
	Long,
	Float,
	Boolean,
	/// A string set, shown but edited only as text.
	Set,
	Null,
}

impl PrefKind {
	fn from_tag(tag: &str) -> Option<Self> {
		Some(match tag {
			"string" => Self::String,
			"int" => Self::Int,
			"long" => Self::Long,
			"float" => Self::Float,
			"boolean" => Self::Boolean,
			"set" => Self::Set,
			"null" => Self::Null,
			_ => return None,
		})
	}

	pub fn tag(self) -> &'static str {
		match self {
			Self::String => "string",
			Self::Int => "int",
			Self::Long => "long",
			Self::Float => "float",
			Self::Boolean => "boolean",
			Self::Set => "set",
			Self::Null => "null",
		}
	}

	/// What a new value can be.
	pub const ADDABLE: [Self; 5] = [
		Self::String,
		Self::Int,
		Self::Long,
		Self::Float,
		Self::Boolean,
	];

	pub fn editable(self) -> bool {
		!matches!(self, Self::Set | Self::Null)
	}

	/// What Android reads back without dropping the value.
	pub fn accepts(self, value: &str) -> bool {
		match self {
			Self::String => true,
			Self::Int => value.parse::<i32>().is_ok(),
			Self::Long => value.parse::<i64>().is_ok(),
			Self::Float => value.parse::<f32>().is_ok_and(f32::is_finite),
			Self::Boolean => matches!(value, "true" | "false"),
			Self::Set | Self::Null => false,
		}
	}
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pref {
	/// Unescaped for Unity files.
	pub name: String,
	pub kind: PrefKind,
	/// Unescaped for Unity strings; a set's items, one per line.
	pub value: String,
	raw_name: String,
	/// As the file has it, until the value is edited.
	raw_value: Option<String>,
	items: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Prefs {
	pub entries: Vec<Pref>,
	/// Unity percent-escapes strings; a file with a plain space or quote in a
	/// string doesn't, so edits there stay plain too.
	escaped: bool,
	/// Unity escapes every name.
	unity: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddError {
	NoName,
	Taken,
	BadValue,
}

/// A file the table can show.
pub fn is_prefs_path(path: &str) -> bool {
	path.contains("/shared_prefs/") && path.ends_with(".xml")
}

fn is_unity(path: &str) -> bool {
	path.ends_with(".v2.playerprefs.xml")
}

impl Prefs {
	/// `None` when the text isn't a `<map>` of known values.
	pub fn parse(path: &str, text: &str) -> Option<Self> {
		let doc = roxmltree::Document::parse(text).ok()?;
		let root = doc.root_element();
		if root.tag_name().name() != "map" {
			return None;
		}
		let mut entries = Vec::new();
		for node in root.children().filter(|n| n.is_element()) {
			let kind = PrefKind::from_tag(node.tag_name().name())?;
			let raw_name = node.attribute("name")?.to_owned();
			let (raw_value, items) = match kind {
				PrefKind::String => (node.text().unwrap_or_default().to_owned(), Vec::new()),
				PrefKind::Set => (
					String::new(),
					node.children()
						.filter(|n| n.is_element())
						.map(|n| n.text().unwrap_or_default().to_owned())
						.collect(),
				),
				PrefKind::Null => (String::new(), Vec::new()),
				_ => (node.attribute("value")?.to_owned(), Vec::new()),
			};
			entries.push(Pref {
				name: String::new(),
				kind,
				value: String::new(),
				raw_name,
				raw_value: Some(raw_value),
				items,
			});
		}
		let escaped = is_unity(path)
			&& entries
				.iter()
				.filter(|p| p.kind == PrefKind::String)
				.all(|p| p.raw_value.as_deref().is_some_and(looks_escaped));
		for pref in &mut entries {
			let raw = pref.raw_value.as_deref().unwrap_or_default();
			pref.name = if is_unity(path) {
				unescape(&pref.raw_name)
			} else {
				pref.raw_name.clone()
			};
			pref.value = match pref.kind {
				PrefKind::String if escaped => unescape(raw),
				PrefKind::Set => pref.items.join("\n"),
				_ => raw.to_owned(),
			};
		}
		Some(Self {
			entries,
			escaped,
			unity: is_unity(path),
		})
	}

	/// `false`, leaving the value as it was, when its type can't hold it.
	pub fn set(&mut self, ix: usize, value: &str) -> bool {
		let Some(pref) = self.entries.get_mut(ix) else {
			return false;
		};
		if !pref.kind.accepts(value) {
			return false;
		}
		if pref.value != value {
			pref.value = value.to_owned();
			pref.raw_value = None;
		}
		true
	}

	/// At the end, named the way the file names the rest.
	pub fn add(&mut self, name: &str, kind: PrefKind, value: &str) -> Result<(), AddError> {
		if name.is_empty() {
			return Err(AddError::NoName);
		}
		if self.entries.iter().any(|p| p.name == name) {
			return Err(AddError::Taken);
		}
		if !kind.editable() || !kind.accepts(value) {
			return Err(AddError::BadValue);
		}
		self.entries.push(Pref {
			name: name.to_owned(),
			kind,
			value: value.to_owned(),
			raw_name: if self.unity {
				escape(name)
			} else {
				name.to_owned()
			},
			raw_value: None,
			items: Vec::new(),
		});
		Ok(())
	}

	pub fn remove(&mut self, ix: usize) {
		if ix < self.entries.len() {
			self.entries.remove(ix);
		}
	}

	/// The file as Android itself writes it.
	pub fn to_xml(&self) -> String {
		let mut out =
			String::from("<?xml version='1.0' encoding='utf-8' standalone='yes' ?>\n<map>\n");
		for pref in &self.entries {
			let name = xml_escape(&pref.raw_name);
			let tag = pref.kind.tag();
			let value = pref.raw_value.clone().unwrap_or_else(|| match pref.kind {
				PrefKind::String if self.escaped => escape(&pref.value),
				_ => pref.value.clone(),
			});
			match pref.kind {
				PrefKind::String => {
					out += &format!(
						"    <string name=\"{name}\">{}</string>\n",
						xml_escape(&value)
					);
				}
				PrefKind::Set => {
					out += &format!("    <set name=\"{name}\">\n");
					for item in &pref.items {
						out += &format!("        <string>{}</string>\n", xml_escape(item));
					}
					out += "    </set>\n";
				}
				PrefKind::Null => out += &format!("    <null name=\"{name}\" />\n"),
				_ => {
					out += &format!(
						"    <{tag} name=\"{name}\" value=\"{}\" />\n",
						xml_escape(&value)
					);
				}
			}
		}
		out + "</map>\n"
	}
}

fn unreserved(b: u8) -> bool {
	b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~')
}

fn looks_escaped(text: &str) -> bool {
	text.bytes().all(|b| unreserved(b) || b == b'%')
}

fn escape(text: &str) -> String {
	text.bytes()
		.map(|b| {
			if unreserved(b) {
				(b as char).to_string()
			} else {
				format!("%{b:02X}")
			}
		})
		.collect()
}

/// A broken `%` sequence is kept as it is.
fn unescape(text: &str) -> String {
	let bytes = text.as_bytes();
	let mut out = Vec::with_capacity(bytes.len());
	let mut i = 0;
	while i < bytes.len() {
		let hex = bytes
			.get(i + 1..i + 3)
			.and_then(|h| std::str::from_utf8(h).ok())
			.and_then(|h| u8::from_str_radix(h, 16).ok());
		match (bytes[i], hex) {
			(b'%', Some(b)) => {
				out.push(b);
				i += 3;
			}
			(b, _) => {
				out.push(b);
				i += 1;
			}
		}
	}
	String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

fn xml_escape(text: &str) -> String {
	let mut out = String::with_capacity(text.len());
	for c in text.chars() {
		match c {
			'&' => out += "&amp;",
			'<' => out += "&lt;",
			'>' => out += "&gt;",
			'"' => out += "&quot;",
			c => out.push(c),
		}
	}
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	const UNITY: &str = "/data/data/com.a/shared_prefs/com.a.v2.playerprefs.xml";

	#[test]
	fn reads_and_writes_unity_prefs() {
		let text = "<?xml version='1.0' encoding='utf-8' standalone='yes' ?>\n<map>\n    \
			<int name=\"Screenmanager%20Fullscreen%20mode\" value=\"1\" />\n    \
			<string name=\"save\">%7B%22coins%22%3A120%7D</string>\n    \
			<float name=\"volume\" value=\"0.5\" />\n    \
			<boolean name=\"seen\" value=\"true\" />\n</map>\n";
		let mut prefs = Prefs::parse(UNITY, text).unwrap();
		assert_eq!(prefs.to_xml(), text);
		assert_eq!(prefs.entries[0].name, "Screenmanager Fullscreen mode");
		assert_eq!(prefs.entries[1].value, "{\"coins\":120}");
		assert!(!prefs.set(0, "1.5"));
		assert!(!prefs.set(2, "inf"));
		assert!(prefs.set(1, "{\"coins\":9000}"));
		assert!(prefs.set(0, "0"));
		let written = prefs.to_xml();
		assert!(written.contains("<string name=\"save\">%7B%22coins%22%3A9000%7D</string>"));
		assert!(written.contains("<int name=\"Screenmanager%20Fullscreen%20mode\" value=\"0\" />"));
		assert_eq!(prefs.add("save", PrefKind::Int, "1"), Err(AddError::Taken));
		assert_eq!(
			prefs.add("Best Time", PrefKind::Int, "x"),
			Err(AddError::BadValue)
		);
		prefs.add("Best Time", PrefKind::Float, "12.5").unwrap();
		prefs.remove(0);
		let written = prefs.to_xml();
		assert!(written.contains("<float name=\"Best%20Time\" value=\"12.5\" />"));
		assert!(!written.contains("Screenmanager"));
	}

	#[test]
	fn keeps_plain_strings_plain() {
		let text = "<map><string name=\"a b\">x &amp; y</string>\
			<set name=\"s\"><string>1</string><string>2</string></set></map>";
		let mut prefs = Prefs::parse("/data/data/com.a/shared_prefs/settings.xml", text).unwrap();
		assert_eq!(prefs.entries[0].value, "x & y");
		assert_eq!(prefs.entries[1].value, "1\n2");
		assert!(prefs.set(0, "a <b>"));
		assert!(
			prefs
				.to_xml()
				.contains("<string name=\"a b\">a &lt;b&gt;</string>")
		);
		assert!(Prefs::parse(UNITY, "<map><weird name=\"x\" /></map>").is_none());
		assert!(Prefs::parse(UNITY, "<list />").is_none());
	}
}
