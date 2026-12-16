//! The GUI binds each data job to the files used at its explicit start.
//! In-memory callers still pin the exact TLS certificate for their one job.
use crate::Identity;
use anyhow::{ensure, Result};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

pub struct PeerPin {
    certificate: Vec<u8>,
    paths: Option<(PathBuf, PathBuf)>,
}

impl From<Vec<u8>> for PeerPin {
    fn from(certificate: Vec<u8>) -> Self {
        Self {
            certificate,
            paths: None,
        }
    }
}

impl PeerPin {
    pub fn enrolled(certificate: Vec<u8>, identity: PathBuf, peer: PathBuf) -> Self {
        Self {
            certificate,
            paths: Some((identity, peer)),
        }
    }

    pub(crate) fn bind(self, local: &Identity) -> (Vec<u8>, Enrollment) {
        let files = self.paths.map(|(identity, peer)| {
            Arc::new(Files {
                identity,
                peer,
                local_certificate: local.certificate.clone(),
                peer_certificate: self.certificate.clone(),
                revoked: AtomicBool::new(false),
            })
        });
        (self.certificate, Enrollment(files))
    }
}

struct Files {
    identity: PathBuf,
    peer: PathBuf,
    local_certificate: Vec<u8>,
    peer_certificate: Vec<u8>,
    revoked: AtomicBool,
}

#[derive(Clone, Default)]
pub(crate) struct Enrollment(Option<Arc<Files>>);

impl Enrollment {
    pub(crate) fn revoked(&self) -> bool {
        self.0
            .as_ref()
            .is_some_and(|files| files.revoked.load(Ordering::Acquire))
    }

    pub(crate) fn verify(&self) -> Result<()> {
        if let Some(files) = &self.0 {
            if !self.revoked()
                && Identity::load(&files.identity)
                    .is_ok_and(|local| local.certificate == files.local_certificate)
                && crate::read_certificate(&files.peer)
                    .is_ok_and(|peer| peer == files.peer_certificate)
            {
                ensure!(!self.revoked(), "data enrollment revoked");
                return Ok(());
            }
            files.revoked.store(true, Ordering::Release);
            anyhow::bail!("data enrollment revoked");
        }
        Ok(())
    }

    pub(crate) async fn check(&self) -> Result<()> {
        if let Some(files) = &self.0 {
            let snapshot = self.clone();
            let work = tokio::task::spawn_blocking(move || snapshot.verify());
            if !matches!(
                tokio::time::timeout(Duration::from_secs(1), work).await,
                Ok(Ok(Ok(())))
            ) {
                files.revoked.store(true, Ordering::Release);
                anyhow::bail!("data enrollment revoked");
            }
        }
        Ok(())
    }

    pub(crate) async fn invalidated(&self) {
        if self.0.is_none() {
            return std::future::pending().await;
        }
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            if self.check().await.is_err() {
                return;
            }
        }
    }
}
