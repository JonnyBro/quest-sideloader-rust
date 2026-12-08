//! Firmware updates for a headset in "Sideload update" mode: the headset asks
//! for the file block by block, and says when it's done.

use std::io::SeekFrom;
use std::path::Path;

use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

use super::{AdbError, Device};

const BLOCK: u64 = 64 * 1024;

impl Device {
	/// `served` gets the bytes sent so far. The headset may read the file
	/// twice, to check it and then to install it, so this can pass the file
	/// size. There is no timeout: installing can take minutes between requests.
	pub async fn sideload_update(
		&self,
		path: &Path,
		served: &(dyn Fn(u64) + Send + Sync),
	) -> Result<(), AdbError> {
		let local_err = |source| AdbError::LocalIo {
			path: path.to_path_buf(),
			source,
		};
		let mut file = tokio::fs::File::open(path).await.map_err(local_err)?;
		let size = file.metadata().await.map_err(local_err)?.len();
		let mut stream = self.open(&format!("sideload-host:{size}:{BLOCK}")).await?;
		let mut buf = vec![0u8; BLOCK as usize];
		let mut total = 0;
		loop {
			let mut request = [0u8; 8];
			if let Err(e) = stream.read_exact(&mut request).await {
				return Err(if e.kind() == std::io::ErrorKind::UnexpectedEof {
					AdbError::Server(rust_i18n::t!("err.ota_closed").into_owned())
				} else {
					e.into()
				});
			}
			match &request {
				b"DONEDONE" => return Ok(()),
				b"FAILFAIL" => {
					return Err(AdbError::Server(
						rust_i18n::t!("err.ota_rejected").into_owned(),
					));
				}
				_ => {}
			}
			let block: u64 = std::str::from_utf8(&request)
				.ok()
				.and_then(|s| s.trim().parse().ok())
				.ok_or_else(|| {
					AdbError::Protocol(format!(
						"unexpected sideload request {:?}",
						String::from_utf8_lossy(&request)
					))
				})?;
			let offset = block * BLOCK;
			if offset >= size {
				return Err(AdbError::Protocol(format!(
					"sideload block {block} is past the end of the file"
				)));
			}
			let len = (size - offset).min(BLOCK) as usize;
			file.seek(SeekFrom::Start(offset))
				.await
				.map_err(local_err)?;
			file.read_exact(&mut buf[..len]).await.map_err(local_err)?;
			stream.write_all(&buf[..len]).await?;
			total += len as u64;
			served(total);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::adb::AdbServer;
	use tokio::net::TcpListener;

	async fn read_request(stream: &mut tokio::net::TcpStream) -> String {
		let mut len = [0u8; 4];
		stream.read_exact(&mut len).await.unwrap();
		let len = usize::from_str_radix(std::str::from_utf8(&len).unwrap(), 16).unwrap();
		let mut body = vec![0u8; len];
		stream.read_exact(&mut body).await.unwrap();
		String::from_utf8(body).unwrap()
	}

	async fn serve(reply_end: &'static [u8]) -> (u16, tokio::task::JoinHandle<Vec<u8>>) {
		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let port = listener.local_addr().unwrap().port();
		let handle = tokio::spawn(async move {
			let (mut s, _) = listener.accept().await.unwrap();
			assert_eq!(read_request(&mut s).await, "host:transport:SER1");
			s.write_all(b"OKAY").await.unwrap();
			let size = 100_000;
			assert_eq!(
				read_request(&mut s).await,
				format!("sideload-host:{size}:65536")
			);
			s.write_all(b"OKAY").await.unwrap();
			let mut got = Vec::new();
			// The second block first, like a check that reads the zip's end.
			for (block, len) in [(1, size - 65536), (0, 65536)] {
				s.write_all(format!("{block:08}").as_bytes()).await.unwrap();
				let mut data = vec![0u8; len];
				s.read_exact(&mut data).await.unwrap();
				got.push((block, data));
			}
			s.write_all(reply_end).await.unwrap();
			got.sort_by_key(|(block, _)| *block);
			got.into_iter().flat_map(|(_, d)| d).collect()
		});
		(port, handle)
	}

	#[tokio::test]
	async fn serves_requested_blocks() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("update.zip");
		let content: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
		std::fs::write(&path, &content).unwrap();

		let (port, server) = serve(b"DONEDONE").await;
		let device = AdbServer::with_port(Some("/no/adb".into()), port).device("SER1");
		let last = std::sync::atomic::AtomicU64::new(0);
		device
			.sideload_update(&path, &|n| {
				last.store(n, std::sync::atomic::Ordering::Relaxed);
			})
			.await
			.unwrap();
		assert_eq!(server.await.unwrap(), content);
		assert_eq!(last.into_inner(), 100_000);

		let (port, _server) = serve(b"FAILFAIL").await;
		let device = AdbServer::with_port(Some("/no/adb".into()), port).device("SER1");
		assert!(device.sideload_update(&path, &|_| {}).await.is_err());
	}
}
