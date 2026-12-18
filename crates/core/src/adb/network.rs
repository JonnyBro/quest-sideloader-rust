//! Cutting single apps off from the network with the kernel firewall. Needs
//! root; the rules last until the headset restarts, so the engine puts them
//! back on connect.

use super::{AdbError, Device};

/// Our own chain, jumped to from `OUTPUT`, so our rules are easy to find.
const CHAIN: &str = "qsr_offline";

impl Device {
	/// Uids with a rule in our chain; empty when there is no chain yet.
	pub async fn offline_uids(&self) -> Result<Vec<u32>, AdbError> {
		let out = self
			.shell(&super::su(&format!("iptables -S {CHAIN} 2>/dev/null")))
			.await?;
		Ok(parse_rules(&out.stdout))
	}

	pub async fn set_offline(&self, package: &str, offline: bool) -> Result<(), AdbError> {
		let uid = self.uid_of(package).await?;
		let rule = format!("{CHAIN} -m owner --uid-owner {uid} -j REJECT");
		let script = if offline {
			format!(
				"for t in iptables ip6tables; do \
				$t -N {CHAIN} 2>/dev/null; \
				$t -C OUTPUT -j {CHAIN} 2>/dev/null || $t -I OUTPUT -j {CHAIN} || exit 1; \
				$t -C {rule} 2>/dev/null || $t -A {rule} || exit 1; done"
			)
		} else {
			// The last rule out takes the chain and its jump with it.
			format!(
				"for t in iptables ip6tables; do \
				while $t -D {rule} 2>/dev/null; do :; done; \
				if ! $t -S {CHAIN} 2>/dev/null | grep -q '^-A'; then \
				while $t -D OUTPUT -j {CHAIN} 2>/dev/null; do :; done; \
				$t -X {CHAIN} 2>/dev/null; fi; done; true"
			)
		};
		let out = self.shell(&super::su(&script)).await?;
		if !out.success() {
			return Err(AdbError::Server(format!(
				"iptables: {}",
				[out.stderr.trim(), out.stdout.trim()].concat()
			)));
		}
		let now = self.offline_uids().await?.contains(&uid);
		if now != offline {
			return Err(AdbError::Server(format!(
				"the firewall rule for {package} didn't change"
			)));
		}
		Ok(())
	}

	/// Puts back the missing rules of `packages`. Returns the apps cut off
	/// again and the ones no longer installed.
	pub async fn restore_offline(
		&self,
		packages: &[String],
	) -> Result<(Vec<String>, Vec<String>), AdbError> {
		let installed = super::parse::parse_packages(&self.shell_ok("pm list packages -U").await?);
		let blocked = self.offline_uids().await?;
		let (mut restored, mut gone) = (Vec::new(), Vec::new());
		for package in packages {
			match installed
				.iter()
				.find(|p| &p.name == package)
				.and_then(|p| p.uid)
			{
				None => gone.push(package.clone()),
				Some(uid) if blocked.contains(&uid) => {}
				Some(_) => {
					self.set_offline(package, true).await?;
					restored.push(package.clone());
				}
			}
		}
		Ok((restored, gone))
	}

	async fn uid_of(&self, package: &str) -> Result<u32, AdbError> {
		let out = self
			.shell_ok(&format!(
				"pm list packages -U {}",
				shell_words::quote(package)
			))
			.await?;
		super::parse::parse_packages(&out)
			.into_iter()
			.find(|p| p.name == package)
			.and_then(|p| p.uid)
			.ok_or_else(|| AdbError::Server(format!("no uid for {package}")))
	}
}

/// `-A qsr_offline -m owner --uid-owner 10123 -j REJECT` lines.
fn parse_rules(text: &str) -> Vec<u32> {
	text.lines()
		.filter_map(|line| {
			let (_, rest) = line.split_once("--uid-owner ")?;
			rest.split_whitespace().next()?.parse().ok()
		})
		.collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn reads_rules() {
		let text = "-N qsr_offline\n\
			-A qsr_offline -m owner --uid-owner 10123 -j REJECT --reject-with icmp-port-unreachable\n\
			-A qsr_offline -m owner --uid-owner 10200 -j REJECT\n";
		assert_eq!(parse_rules(text), [10123, 10200]);
	}

	#[tokio::test]
	async fn restores_only_missing_rules() {
		let fake = super::super::testing::FakeAdb::start().await;
		let device =
			super::super::AdbServer::with_port(Some("/no/adb".into()), fake.port).device("SER1");
		{
			let mut rec = fake.recorded.lock().unwrap();
			rec.answer(
				"pm list packages -U",
				"package:com.a uid:10100\npackage:com.b uid:10101\n",
			);
			let rule = |uid: u32| format!("-A {CHAIN} -m owner --uid-owner {uid} -j REJECT\n");
			rec.answer("iptables -S", &rule(10100));
			rec.answer("iptables -S", &(rule(10100) + &rule(10101)));
		}
		let wanted = ["com.a", "com.b", "com.gone"].map(String::from);
		let (restored, gone) = device.restore_offline(&wanted).await.unwrap();
		assert_eq!(restored, ["com.b"]);
		assert_eq!(gone, ["com.gone"]);
		let rec = fake.recorded.lock().unwrap();
		let added: Vec<_> = rec
			.shell
			.iter()
			.filter(|c| c.contains(&format!(" -A {CHAIN}")))
			.collect();
		assert_eq!(added.len(), 1);
		assert!(added[0].contains("--uid-owner 10101"));
	}
}
