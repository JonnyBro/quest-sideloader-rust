//! App names read from the APKs on the headset. Only `AndroidManifest.xml` and
//! `resources.arsc` are fetched, not the APK itself, and kept per version.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::adb::{AdbError, Device, Package};

const EOCD_SIGNATURE: u32 = 0x0605_4b50;
const CENTRAL_SIGNATURE: u32 = 0x0201_4b50;
/// The end record plus the longest possible zip comment.
const TAIL_LEN: u64 = 22 + 0xffff;
/// A resource table bigger than this isn't worth pulling for one name.
const MAX_ENTRY: u64 = 32 * 1024 * 1024;
const WANTED: [&str; 2] = ["AndroidManifest.xml", "resources.arsc"];

/// Names by `package@version`; an empty name means the APK has none.
pub struct LabelCache {
	file: PathBuf,
	work_dir: PathBuf,
	labels: HashMap<String, String>,
}

impl LabelCache {
	pub fn load(file: PathBuf, work_dir: PathBuf) -> Self {
		let labels = std::fs::read_to_string(&file)
			.ok()
			.and_then(|text| serde_json::from_str(&text).ok())
			.unwrap_or_default();
		Self {
			file,
			work_dir,
			labels,
		}
	}

	/// Names of `packages`, reading the ones not seen before from the headset.
	pub async fn labels(
		&mut self,
		device: &Device,
		packages: &[Package],
	) -> HashMap<String, String> {
		let mut changed = false;
		for package in packages {
			let key = cache_key(package);
			if self.labels.contains_key(&key) {
				continue;
			}
			let Some(apk) = &package.apk else { continue };
			let label = match read_label(device, apk, &self.work_dir, &package.name).await {
				Ok(label) => label.unwrap_or_default(),
				Err(e) => {
					tracing::debug!("no label for {}: {e}", package.name);
					continue;
				}
			};
			self.labels.insert(key, label);
			changed = true;
		}
		if changed {
			self.save();
		}
		packages
			.iter()
			.filter_map(|p| {
				let label = self.labels.get(&cache_key(p))?;
				(!label.is_empty()).then(|| (p.name.clone(), label.clone()))
			})
			.collect()
	}

	fn save(&self) {
		let text = serde_json::to_string(&self.labels).expect("a string map serializes");
		let written = self
			.file
			.parent()
			.map_or(Ok(()), std::fs::create_dir_all)
			.and_then(|()| std::fs::write(&self.file, text));
		if let Err(e) = written {
			tracing::warn!("couldn't save {}: {e}", self.file.display());
		}
	}
}

fn cache_key(package: &Package) -> String {
	format!("{}@{}", package.name, package.version_code.unwrap_or(0))
}

#[derive(Debug, PartialEq, Eq)]
struct Entry {
	/// The central directory record, as stored.
	record: Vec<u8>,
	local_offset: u64,
	compressed: u64,
}

async fn read_label(
	device: &Device,
	apk: &str,
	work_dir: &Path,
	package: &str,
) -> Result<Option<String>, AdbError> {
	let size_text = device
		.shell(&format!("stat -c %s {}", shell_words::quote(apk)))
		.await?;
	let size: u64 = size_text
		.stdout
		.trim()
		.parse()
		.map_err(|_| AdbError::Protocol(format!("no size for {apk}")))?;
	let tail_start = size.saturating_sub(TAIL_LEN);
	let tail = device
		.read_range(apk, tail_start, size - tail_start)
		.await?;
	let Some((cd_offset, cd_size)) = find_central_directory(&tail) else {
		return Ok(None);
	};
	let central = if cd_offset >= tail_start {
		let start = (cd_offset - tail_start) as usize;
		tail.get(start..start + cd_size as usize)
			.map(<[u8]>::to_vec)
			.unwrap_or_default()
	} else {
		device.read_range(apk, cd_offset, cd_size).await?
	};
	let entries = wanted_entries(&central);
	if entries.is_empty() || entries.iter().any(|e| e.compressed > MAX_ENTRY) {
		return Ok(None);
	}
	let mut locals = Vec::new();
	for entry in &entries {
		let header = device.read_range(apk, entry.local_offset, 30).await?;
		let (Some(name_len), Some(extra_len)) = (u16_at(&header, 26), u16_at(&header, 28)) else {
			return Ok(None);
		};
		let len = 30 + u64::from(name_len) + u64::from(extra_len) + entry.compressed;
		locals.push(device.read_range(apk, entry.local_offset, len).await?);
	}
	let zip = build_zip(&entries, &locals);
	let file = work_dir.join(format!("{package}.apk"));
	let read = std::fs::create_dir_all(work_dir)
		.and_then(|()| std::fs::write(&file, zip))
		.map_err(|e| AdbError::Protocol(e.to_string()))
		.map(|()| {
			apk_info::Apk::new(&file)
				.ok()
				.and_then(|apk| apk.get_application_label())
				.map(|label| label.trim().to_owned())
				.filter(|label| !label.is_empty())
		});
	let _ = std::fs::remove_file(&file);
	read
}

/// The central directory's offset and size from the end record in `tail`.
/// Zip64 archives, over 4 GiB, are left out.
fn find_central_directory(tail: &[u8]) -> Option<(u64, u64)> {
	let at = (0..tail.len().saturating_sub(21))
		.rev()
		.find(|&i| u32_at(tail, i) == Some(EOCD_SIGNATURE))?;
	let size = u32_at(tail, at + 12)?;
	let offset = u32_at(tail, at + 16)?;
	(offset != u32::MAX && size != u32::MAX).then_some((u64::from(offset), u64::from(size)))
}

fn wanted_entries(central: &[u8]) -> Vec<Entry> {
	let mut entries = Vec::new();
	let mut at = 0;
	while u32_at(central, at) == Some(CENTRAL_SIGNATURE) {
		let (Some(compressed), Some(name_len), Some(extra_len), Some(comment_len), Some(offset)) = (
			u32_at(central, at + 20),
			u16_at(central, at + 28),
			u16_at(central, at + 30),
			u16_at(central, at + 32),
			u32_at(central, at + 42),
		) else {
			break;
		};
		let name_end = at + 46 + usize::from(name_len);
		let end = name_end + usize::from(extra_len) + usize::from(comment_len);
		let (Some(name), Some(record)) = (central.get(at + 46..name_end), central.get(at..end))
		else {
			break;
		};
		if WANTED.iter().any(|w| w.as_bytes() == name) {
			entries.push(Entry {
				record: record.to_vec(),
				local_offset: u64::from(offset),
				compressed: u64::from(compressed),
			});
		}
		at = end;
	}
	entries
}

/// A zip of just these entries: each local header and data as read, then the
/// central records with their offsets moved to the new places.
fn build_zip(entries: &[Entry], locals: &[Vec<u8>]) -> Vec<u8> {
	let mut out = Vec::new();
	let mut offsets = Vec::new();
	for local in locals {
		offsets.push(out.len() as u32);
		out.extend_from_slice(local);
	}
	let central_start = out.len() as u32;
	for (entry, offset) in entries.iter().zip(offsets) {
		let mut record = entry.record.clone();
		record[42..46].copy_from_slice(&offset.to_le_bytes());
		out.extend_from_slice(&record);
	}
	let central_size = out.len() as u32 - central_start;
	let count = entries.len() as u16;
	out.extend_from_slice(&EOCD_SIGNATURE.to_le_bytes());
	out.extend_from_slice(&[0; 4]);
	out.extend_from_slice(&count.to_le_bytes());
	out.extend_from_slice(&count.to_le_bytes());
	out.extend_from_slice(&central_size.to_le_bytes());
	out.extend_from_slice(&central_start.to_le_bytes());
	out.extend_from_slice(&[0; 2]);
	out
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
	Some(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
	Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::io::Write;

	fn zip_with(files: &[(&str, &[u8])]) -> Vec<u8> {
		let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
		let options = zip::write::SimpleFileOptions::default()
			.compression_method(zip::CompressionMethod::Deflated);
		for (name, data) in files {
			zip.start_file(*name, options).unwrap();
			zip.write_all(data).unwrap();
		}
		zip.finish().unwrap().into_inner()
	}

	#[test]
	fn keeps_only_the_wanted_entries() {
		let original = zip_with(&[
			("classes.dex", b"code code code"),
			("AndroidManifest.xml", b"manifest bytes"),
			("assets/big.bin", &[7u8; 4096]),
			("resources.arsc", b"resource table"),
		]);
		let (offset, size) = find_central_directory(&original).unwrap();
		let central = &original[offset as usize..(offset + size) as usize];
		let entries = wanted_entries(central);
		assert_eq!(entries.len(), 2);
		let locals: Vec<Vec<u8>> = entries
			.iter()
			.map(|e| {
				let at = e.local_offset as usize;
				let name_len = u16_at(&original, at + 26).unwrap() as usize;
				let extra_len = u16_at(&original, at + 28).unwrap() as usize;
				original[at..at + 30 + name_len + extra_len + e.compressed as usize].to_vec()
			})
			.collect();
		let rebuilt = build_zip(&entries, &locals);
		let mut archive = zip::ZipArchive::new(std::io::Cursor::new(rebuilt)).unwrap();
		let mut names: Vec<String> = archive
			.file_names()
			.map(|n| n.unwrap().into_owned())
			.collect();
		names.sort();
		assert_eq!(names, ["AndroidManifest.xml", "resources.arsc"]);
		let mut text = String::new();
		std::io::Read::read_to_string(&mut archive.by_name("resources.arsc").unwrap(), &mut text)
			.unwrap();
		assert_eq!(text, "resource table");
	}
}
