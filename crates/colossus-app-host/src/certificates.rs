//! VS Code imports public CA certificates into its own storage. The client
//! identity stays on the inherited pipes and is never materialized here.
use crate::wire::Result;
use colossus_home::{ColossusHome, ConfinedRoot};
use colossus_sdk::{HostSecret, SidecarBootstrapConfig};
use colossus_sidecar_protocol::SecretString;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use std::{
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
};
use uuid::Uuid;

const MAX_CA_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Certificates {
    ca: Option<CaBundle>,
    client: Option<ClientPair>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CaBundle {
    id: String,
    sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientPair {
    certificate: SecretString,
    key: SecretString,
}

impl CaBundle {
    fn verified_bytes(&self, home: &Path) -> Result<Vec<u8>> {
        // The editor can name an imported copy, never nominate a path.
        let id = Uuid::parse_str(&self.id)?;
        let directory = home
            .parent()
            .ok_or("invalid managed home")?
            .join("certificates");
        let path = directory.join(format!("{id}.pem"));
        if !directory.symlink_metadata()?.is_dir() || !path.symlink_metadata()?.is_file() {
            return Err("invalid CA file".into());
        }
        let mut contents = Vec::new();
        std::fs::File::open(&path)?
            .take(MAX_CA_BYTES + 1)
            .read_to_end(&mut contents)?;
        if contents.is_empty()
            || contents.len() as u64 > MAX_CA_BYTES
            || format!("{:x}", Sha256::digest(&contents)) != self.sha256
        {
            return Err("invalid CA digest".into());
        }
        Ok(contents)
    }
}

// The supervisor reopens the configured path on every child bootstrap. Give
// it a fresh owner-private snapshot of the verified bytes for this lifecycle,
// independent of later rotation, removal or replacement of the editor copy.
pub(crate) struct CaSnapshot {
    root: ConfinedRoot,
    path: PathBuf,
}

impl CaSnapshot {
    fn create(home: &ColossusHome, ca: &CaBundle) -> Result<Self> {
        let contents = ca.verified_bytes(home.root())?;
        let root = home.confined_root();
        let name = format!("vscode-ca-{}.pem", Uuid::now_v7());
        let opened = root.open_file(Path::new(&name))?;
        if !opened.was_created() {
            return Err("CA snapshot collision".into());
        }
        let snapshot = Self {
            root: root.clone(),
            path: opened.path().to_owned(),
        };
        let mut output = opened.file();
        output.write_all(&contents)?;
        output.sync_all()?;
        opened.revalidate(root)?;
        Ok(snapshot)
    }
}

impl Drop for CaSnapshot {
    fn drop(&mut self) {
        if self.root.revalidate_file(&self.path).is_ok() {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

impl Certificates {
    pub(crate) fn apply(
        self,
        home: &ColossusHome,
        mut bootstrap: SidecarBootstrapConfig,
    ) -> Result<(SidecarBootstrapConfig, Option<CaSnapshot>)> {
        let snapshot = self
            .ca
            .as_ref()
            .map(|ca| CaSnapshot::create(home, ca))
            .transpose()?;
        if let Some(ca) = &snapshot {
            bootstrap = bootstrap.with_additional_ca_bundle_path(&ca.path)?;
        }
        if let Some(pair) = self.client {
            bootstrap = bootstrap.with_client_identity(
                HostSecret::new(pair.certificate.expose().to_owned())?,
                HostSecret::new(pair.key.expose().to_owned())?,
            );
        }
        Ok((bootstrap, snapshot))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_complete_identity_pairs_and_never_a_supplied_path() {
        for input in [
            r#"{"client":{"certificate":"leaf"}}"#,
            r#"{"client":{"key":"private"}}"#,
            r#"{"ca":{"id":"a","sha256":"b","path":"/tmp/arbitrary.pem"}}"#,
            r#"{"ca_bundle_path":"custom"}"#,
        ] {
            assert!(serde_json::from_str::<Certificates>(input).is_err());
        }
        let traversal = CaBundle {
            id: "../other".into(),
            sha256: String::new(),
        };
        assert!(traversal.verified_bytes(Path::new("home")).is_err());
    }
}
