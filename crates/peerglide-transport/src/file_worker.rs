//! One local file job with a bounded event queue and a dedicated runtime.
pub use crate::file_transfer::{Decision, Offer, PreparedDropPath, ReceiveResult, ReceivedFile};
use crate::{
    data,
    drag_intent::{Hover, Released},
    file_transfer::{self, Cancellation, ReceiveFinalization, ReceiveOptions, Source},
    Identity,
};
use anyhow::{ensure, Context, Result};
use peerglide_protocol::peer_destination;
pub use peerglide_transfer::{codec::FileOutcome, History, HistoryState, MAX_FILE_BYTES};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use tokio::sync::{oneshot, watch};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const LISTEN_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub enum Request {
    Send {
        target: SocketAddr,
        source: PathBuf,
        resume_id: Option<[u8; 16]>,
        prepare_handoff: bool,
    },
    Receive {
        bind: data::ReceiveBind,
        budget: u64,
    },
}

/// Only held in memory by the local controller. Never send or log this value.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SourceStamp([u8; 32]);

pub enum Event {
    Prepared([u8; 16], SourceStamp),
    SourceChanged,
    Listening(SocketAddr),
    Offer(Offer),
    Sent {
        outcome: FileOutcome,
        handoff: Option<(SocketAddr, crate::file_drop_link::SentReceipt)>,
    },
    Received {
        result: ReceiveResult,
        bind: SocketAddr,
    },
    Stopped,
    Failed,
}

#[derive(Clone, Copy)]
pub struct Progress {
    pub bytes: u64,
    pub total: u64,
    pub verified_locally: bool,
}

pub struct Job {
    stop: watch::Sender<bool>,
    cancellation: Cancellation,
    decision: Option<oneshot::Sender<Decision>>,
    offer_pending: bool,
    events: mpsc::Receiver<Event>,
    progress: Arc<Mutex<Option<Progress>>>,
    owner: JoinHandle<()>,
}

impl Job {
    pub fn poll(&mut self) -> Option<Event> {
        let event = self.events.try_recv().ok()?;
        self.offer_pending = matches!(event, Event::Offer(_));
        Some(event)
    }

    pub fn progress(&self) -> Option<Progress> {
        self.progress.lock().ok().and_then(|progress| *progress)
    }

    pub fn decide(&mut self, decision: Decision) -> Result<()> {
        ensure!(
            self.offer_pending && !*self.stop.borrow(),
            "no file approval pending"
        );
        self.offer_pending = false;
        self.decision
            .take()
            .context("no file approval pending")?
            .send(decision)
            .map_err(|_| anyhow::anyhow!("file approval ended"))
    }

    pub fn stop(&self) {
        self.cancellation.stop();
        self.stop.send_replace(true);
    }

    pub fn is_finished(&self) -> bool {
        self.owner.is_finished()
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Status {
    drop_intent: Option<(Released, Hover)>,
    expected: Option<SourceStamp>,
    events: mpsc::SyncSender<Event>,
    progress: Arc<Mutex<Option<Progress>>>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Status {
    fn check_offer(&self, id: [u8; 16]) -> Result<()> {
        if let Some((release, hover)) = &self.drop_intent {
            ensure!(release.correlation(*hover)? == id, "unrelated file offer");
        }
        Ok(())
    }

    fn post(&self, event: Event) -> Result<()> {
        self.events
            .try_send(event)
            .map_err(|_| anyhow::anyhow!("file controller unavailable"))?;
        (self.wake)();
        Ok(())
    }

    fn progress(&self, progress: Progress) {
        if let Ok(mut snapshot) = self.progress.lock() {
            *snapshot = Some(progress);
        }
    }
}

pub fn start(
    request: Request,
    identity: Identity,
    pinned_peer: Vec<u8>,
    wake: Arc<dyn Fn() + Send + Sync>,
) -> Result<Job> {
    start_checked(request, identity, pinned_peer, wake, None)
}

pub fn start_checked(
    request: Request,
    identity: Identity,
    pinned_peer: impl Into<data::PeerPin>,
    wake: Arc<dyn Fn() + Send + Sync>,
    expected: Option<SourceStamp>,
) -> Result<Job> {
    launch(request, identity, pinned_peer.into(), wake, expected, None)
}

/// Only after a local copy release and independent file permission. The
/// receiver still has to decide on the exact offer before any file is written.
pub fn start_drop(
    request: Request,
    identity: Identity,
    pinned_peer: data::PeerPin,
    wake: Arc<dyn Fn() + Send + Sync>,
    release: Released,
    current: Hover,
) -> Result<Job> {
    launch(
        request,
        identity,
        pinned_peer,
        wake,
        None,
        Some((release, current)),
    )
}

fn launch(
    mut request: Request,
    identity: Identity,
    pinned_peer: data::PeerPin,
    wake: Arc<dyn Fn() + Send + Sync>,
    expected: Option<SourceStamp>,
    drop_intent: Option<(Released, Hover)>,
) -> Result<Job> {
    if let Request::Send { target, .. } = &mut request {
        *target = peer_destination(*target).context("invalid file transfer destination")?;
    }
    let (tx, events) = mpsc::sync_channel(4);
    let (approve, decision) = oneshot::channel();
    let receive = matches!(request, Request::Receive { .. });
    let (stop, mut stopped) = watch::channel(false);
    let (pinned_peer, enrollment) = pinned_peer.bind(&identity);
    if let Some((release, current)) = &drop_intent {
        let id = release.file_id(*current, &pinned_peer, !receive)?;
        if let Request::Send { resume_id, .. } = &mut request {
            ensure!(resume_id.is_none(), "a drag must start a new copy");
            *resume_id = Some(id);
        }
    }
    let cancellation = Cancellation::bound(enrollment.clone());
    let progress = Arc::new(Mutex::new(None));
    let status = Status {
        drop_intent,
        expected,
        events: tx,
        progress: progress.clone(),
        wake,
    };
    let job_stop = cancellation.clone();
    let owner = thread::Builder::new()
        .name("linko-file-data".into())
        .spawn(move || {
            let result = (|| -> Result<Event> {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    // Keep enrollment checks independent of long file hashing.
                    .max_blocking_threads(2)
                    .enable_all()
                    .build()?;
                runtime.block_on(async {
                    enrollment.check().await?;
                    let publishing = AtomicBool::new(false);
                    let finalization = ReceiveFinalization {
                        started: &publishing,
                        stopped: stopped.clone(),
                    };
                    let job = run(
                        request,
                        identity,
                        pinned_peer,
                        decision,
                        job_stop,
                        &status,
                        finalization,
                    );
                    tokio::pin!(job);
                    tokio::select! {
                        biased;
                        _ = stopped.wait_for(|stopped| *stopped) => {
                            if publishing.load(Ordering::Acquire) {
                                job.await
                            } else {
                                Ok(Event::Stopped)
                            }
                        }
                        _ = enrollment.invalidated() => {
                            if publishing.load(Ordering::Acquire) {
                                job.await
                            } else {
                                Ok(Event::Failed)
                            }
                        }
                        result = &mut job => result,
                    }
                })
                // Drop the dedicated runtime before posting the terminal event.
                // This also joins any in-flight file and enrollment checks.
            })();
            let _ = status.post(result.unwrap_or(Event::Failed));
        })?;
    Ok(Job {
        stop,
        cancellation,
        decision: receive.then_some(approve),
        offer_pending: false,
        events,
        progress,
        owner,
    })
}

/// Scan one explicitly selected local receive directory off the desktop owner.
pub fn inspect_history(
    directory: PathBuf,
    wake: Arc<dyn Fn() + Send + Sync>,
) -> Result<mpsc::Receiver<io::Result<History>>> {
    let (send, receive) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("linko-file-history".into())
        .spawn(move || {
            let history = peerglide_transfer::receive_history(&directory);
            if send.try_send(history).is_ok() {
                wake();
            }
        })?;
    Ok(receive)
}

async fn run(
    request: Request,
    identity: Identity,
    pinned_peer: Vec<u8>,
    decision: oneshot::Receiver<Decision>,
    stop: Cancellation,
    status: &Status,
    finalization: ReceiveFinalization<'_>,
) -> Result<Event> {
    match request {
        Request::Send {
            target,
            source,
            resume_id,
            prepare_handoff,
        } => {
            let source = Source::open(source, resume_id, stop.clone()).await?;
            let stamp = SourceStamp(source.content_digest());
            if status.expected.is_some_and(|expected| expected != stamp) {
                return Ok(Event::SourceChanged);
            }
            status.post(Event::Prepared(source.id(), stamp))?;
            let bind = match target.ip() {
                IpAddr::V4(_) => SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
                IpAddr::V6(_) => SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)),
            };
            let endpoint = data::endpoint(bind, &identity, &pinned_peer)?;
            let connecting = endpoint.connect(target, "peerglide.local")?;
            let connection = tokio::time::timeout(CONNECT_TIMEOUT, connecting).await??;
            status.check_offer(source.id())?;
            let progress = |p: file_transfer::SentProgress| {
                status.progress(Progress {
                    bytes: p.queued_bytes,
                    total: p.total_bytes,
                    verified_locally: false,
                });
            };
            let (outcome, receipt) = if prepare_handoff {
                file_transfer::send_for_drop(&connection, &pinned_peer, source, stop, progress)
                    .await?
            } else {
                (
                    file_transfer::send(&connection, &pinned_peer, source, stop, progress).await?,
                    None,
                )
            };
            Ok(Event::Sent {
                outcome,
                handoff: receipt.map(|receipt| (target, receipt)),
            })
        }
        Request::Receive { bind, budget } => {
            let endpoint = bind.endpoint(&identity, &pinned_peer)?;
            let bound = endpoint.local_addr()?;
            status.post(Event::Listening(bound))?;
            let connection = data::accept_pinned(&endpoint, &pinned_peer, LISTEN_TIMEOUT).await?;
            let result = file_transfer::receive_with_finalization(
                &connection,
                &pinned_peer,
                ReceiveOptions { budget, stop },
                |offer| async {
                    status.check_offer(offer.id)?;
                    status.post(Event::Offer(offer))?;
                    decision.await.context("file approval ended")
                },
                |p| {
                    status.progress(Progress {
                        bytes: p.verified_bytes,
                        total: p.total_bytes,
                        verified_locally: true,
                    });
                },
                Some(finalization),
            )
            .await?;
            Ok(Event::Received {
                result,
                bind: bind.reservation_address(bound, connection.remote_address()),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerglide_transfer::{
        codec::{Frame, Kind},
        data_policy::Permissions,
        Manifest, CHUNK_BYTES,
    };
    use std::{fs, time::Instant};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Result<Self> {
            let root = std::env::temp_dir().join(format!(
                "linko-file-job-{}-{}",
                std::process::id(),
                rand::random::<u64>()
            ));
            fs::create_dir(&root)?;
            Ok(Self(root))
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn next(job: &mut Job) -> Result<Event> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(event) = job.poll() {
                return Ok(event);
            }
            ensure!(Instant::now() < deadline, "file worker event timed out");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn history_query_wakes_without_network_or_directory_changes() -> Result<()> {
        let fixture = Fixture::new()?;
        let (send, wake) = mpsc::sync_channel(1);
        let query = inspect_history(
            fixture.0.clone(),
            Arc::new(move || {
                let _ = send.try_send(());
            }),
        )?;
        wake.recv_timeout(Duration::from_secs(5))?;
        let history = query.recv_timeout(Duration::from_secs(5))??;
        assert!(history.entries.is_empty());
        assert!(fs::read_dir(&fixture.0)?.next().is_none());
        Ok(())
    }

    #[test]
    fn independent_jobs_publish_local_progress_and_receipts() -> Result<()> {
        loopback(false, "127.0.0.1:0".parse()?, false, false)
    }

    #[test]
    fn file_workers_publish_verified_contents_over_ipv6() -> Result<()> {
        loopback(false, "[::1]:0".parse()?, false, false)
    }

    #[test]
    fn file_worker_connects_to_a_mapped_ipv4_target() -> Result<()> {
        loopback(false, "127.0.0.1:0".parse()?, true, false)
    }

    #[test]
    fn default_file_listener_accepts_only_the_paired_peer_on_either_family() -> Result<()> {
        for address in ["127.0.0.1:0", "[::1]:0"] {
            loopback(false, address.parse()?, false, true)?;
        }
        Ok(())
    }

    #[test]
    fn stopping_a_pending_offer_leaves_the_selected_directory_untouched() -> Result<()> {
        loopback(true, "127.0.0.1:0".parse()?, false, false)
    }

    struct FilePeer {
        _endpoint: quinn::Endpoint,
        connection: quinn::Connection,
        consent: data::Consent,
        send: data::Sender,
        receive: data::Receiver,
    }

    impl FilePeer {
        async fn offer(
            job: &mut Job,
            identity: &Identity,
            peer_pin: &[u8],
            id: [u8; 16],
            manifest: Manifest,
        ) -> Result<Self> {
            let Event::Listening(address) = next_async(job).await? else {
                anyhow::bail!("file listener did not start");
            };
            let endpoint = data::endpoint("127.0.0.1:0".parse()?, identity, peer_pin)?;
            let connection = endpoint.connect(address, "peerglide.local")?.await?;
            let stream = data::open(
                &connection,
                peer_pin,
                data::Capabilities {
                    files: true,
                    ..data::Capabilities::default()
                },
            )
            .await?;
            let (mut consent, mut send, receive) =
                stream.into_session((2 * CHUNK_BYTES + 4096) as u64, 4096)?;
            consent.grant(
                Permissions {
                    file_send: true,
                    ..Permissions::default()
                },
                10_000,
            )?;
            send.write(&Frame::Offer { id, manifest }).await?;
            let Event::Offer(offer) = next_async(job).await? else {
                anyhow::bail!("file approval did not arrive");
            };
            assert_eq!(offer.id, id);
            Ok(Self {
                _endpoint: endpoint,
                connection,
                consent,
                send,
                receive,
            })
        }

        async fn reply(&mut self, kind: Kind) -> Result<Frame> {
            let admitted = self
                .receive
                .read_file(&[kind], Duration::from_secs(5))
                .await?;
            self.consent.apply_received(admitted, Ok)
        }

        async fn chunk(&mut self, id: [u8; 16], index: u32, bytes: &[u8]) -> Result<()> {
            self.send
                .write(&Frame::Chunk {
                    id,
                    index,
                    bytes: bytes.to_vec(),
                })
                .await
        }
    }

    #[tokio::test]
    async fn changed_peer_after_approval_blocks_the_final_file() -> Result<()> {
        let fixture = Fixture::new()?;
        let source = fixture.0.join("shared.bin");
        let destination = fixture.0.join("received");
        let bytes = b"file fixture";
        fs::write(&source, bytes)?;
        fs::create_dir(&destination)?;
        let sender = Identity::generate()?;
        let local = fixture.0.join("identity");
        let receiver = Identity::create(&local)?;
        let certificate = receiver.certificate.clone();
        let path = fixture.0.join("peer.der");
        fs::write(&path, &sender.certificate)?;
        let pin = data::PeerPin::enrolled(sender.certificate.clone(), local, path.clone());
        let bind = data::ReceiveBind::Explicit("127.0.0.1:0".parse()?);
        let request = Request::Receive { bind, budget: 1024 };
        let mut job = start_checked(request, receiver, pin, Arc::new(|| {}), None)?;
        let id = [9; 16];
        let manifest = Manifest::from_file(&source)?;
        let mut peer = FilePeer::offer(&mut job, &sender, &certificate, id, manifest).await?;
        job.decide(Decision::Accept {
            directory: destination.clone(),
            resume: false,
        })?;
        assert!(matches!(
            peer.reply(Kind::FileAccepted).await?,
            Frame::FileAccepted { next_chunk: 0, .. }
        ));
        fs::write(path, Identity::generate()?.certificate)?;
        peer.chunk(id, 0, bytes).await?;
        assert!(matches!(next_async(&mut job).await?, Event::Failed));
        assert!(!destination.join("shared.bin").exists());
        Ok(())
    }

    #[tokio::test]
    async fn stopping_after_publication_preserves_the_verified_local_result() -> Result<()> {
        let fixture = Fixture::new()?;
        let source = fixture.0.join("shared.bin");
        let destination = fixture.0.join("received");
        let bytes = b"stopped after file publication";
        fs::write(&source, bytes)?;
        fs::create_dir(&destination)?;
        let manifest = Manifest::from_file(&source)?;
        let sender = Identity::generate()?;
        let receiver = Identity::generate()?;
        let peer_pin = receiver.certificate.clone();
        let bind = data::ReceiveBind::Explicit("127.0.0.1:0".parse()?);
        let mut job = start(
            Request::Receive { bind, budget: 1024 },
            receiver,
            sender.certificate.clone(),
            Arc::new(|| {}),
        )?;
        let id = [7; 16];
        let mut peer = FilePeer::offer(&mut job, &sender, &peer_pin, id, manifest).await?;
        job.decide(Decision::Accept {
            directory: destination.clone(),
            resume: false,
        })?;
        assert!(
            matches!(peer.reply(Kind::FileAccepted).await?, Frame::FileAccepted { id: accepted_id, next_chunk: 0 } if accepted_id == id)
        );
        peer.chunk(id, 0, bytes).await?;
        assert!(
            matches!(peer.reply(Kind::FileResult).await?, Frame::FileResult { id: finished, outcome: FileOutcome::Committed } if finished == id)
        );

        // Keep the peer alive so only local stop can end the receipt wait.
        job.stop();
        let Event::Received { result, .. } =
            tokio::time::timeout(Duration::from_secs(2), next_async(&mut job)).await??
        else {
            anyhow::bail!("worker lost the file publication result");
        };
        assert_eq!(result.outcome, FileOutcome::Committed);
        assert!(result.report_queued && result.file.is_some());
        assert_eq!(fs::read(destination.join("shared.bin"))?, bytes);
        peer.connection
            .close(0u8.into(), b"local publication observed");
        Ok(())
    }

    #[tokio::test]
    async fn a_stopped_or_disconnected_transfer_resumes_its_verified_wire_prefix() -> Result<()> {
        for receive_stopped in [false, true] {
            let fixture = Fixture::new()?;
            let source = fixture.0.join("shared.bin");
            let destination = fixture.0.join("received");
            let receiver_dir = fixture.0.join("identity");
            let mut bytes = vec![0x81; CHUNK_BYTES];
            bytes.extend_from_slice(b"second chunk of the file");
            fs::write(&source, &bytes)?;
            fs::create_dir(&destination)?;
            let manifest = Manifest::from_file(&source)?;
            let sender = Identity::generate()?;
            let peer_pin = Identity::create(&receiver_dir)?.certificate;
            let id = [8; 16];
            let start_receiver = || {
                start(
                    Request::Receive {
                        bind: data::ReceiveBind::Explicit("127.0.0.1:0".parse()?),
                        budget: bytes.len() as u64,
                    },
                    Identity::load(&receiver_dir)?,
                    sender.certificate.clone(),
                    Arc::new(|| {}),
                )
            };

            let mut first = start_receiver()?;
            let mut peer =
                FilePeer::offer(&mut first, &sender, &peer_pin, id, manifest.clone()).await?;
            first.decide(Decision::Accept {
                directory: destination.clone(),
                resume: false,
            })?;
            assert!(
                matches!(peer.reply(Kind::FileAccepted).await?, Frame::FileAccepted { id: accepted_id, next_chunk: 0 } if accepted_id == id)
            );
            peer.chunk(id, 0, &bytes[..CHUNK_BYTES]).await?;
            tokio::time::timeout(Duration::from_secs(5), async {
                while !first.progress().is_some_and(|progress| {
                    progress.verified_locally && progress.bytes == CHUNK_BYTES as u64
                }) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await?;
            if receive_stopped {
                first.stop();
            } else {
                peer.connection
                    .close(0u8.into(), b"initial file transfer interrupted");
            }
            assert!(matches!(
                (receive_stopped, next_async(&mut first).await?),
                (true, Event::Stopped) | (false, Event::Failed)
            ));
            drop(peer);
            assert!(!destination.join("shared.bin").try_exists()?);

            let mut resumed = start_receiver()?;
            let mut peer = FilePeer::offer(&mut resumed, &sender, &peer_pin, id, manifest).await?;
            resumed.decide(Decision::Accept {
                directory: destination.clone(),
                resume: true,
            })?;
            assert!(
                matches!(peer.reply(Kind::FileAccepted).await?, Frame::FileAccepted { id: accepted_id, next_chunk: 1 } if accepted_id == id)
            );
            peer.chunk(id, 1, &bytes[CHUNK_BYTES..]).await?;
            assert!(
                matches!(peer.reply(Kind::FileResult).await?, Frame::FileResult { id: finished, outcome: FileOutcome::Committed } if finished == id)
            );
            peer.connection.close(0u8.into(), b"resumed file observed");
            assert!(matches!(
                next_async(&mut resumed).await?,
                Event::Received {
                    result: ReceiveResult {
                        outcome: FileOutcome::Committed,
                        report_queued: true,
                        file: Some(_),
                    },
                    ..
                }
            ));
            assert_eq!(fs::read(destination.join("shared.bin"))?, bytes);
        }
        Ok(())
    }

    #[tokio::test]
    async fn released_file_drag_requires_matching_offer_and_explicit_approval() -> Result<()> {
        use crate::{drag_intent, layout_reservation};
        use quinn::{Connection, Endpoint};
        use std::future::IntoFuture;

        async fn pair(a: &Endpoint, b: &Endpoint) -> Result<(Connection, Connection)> {
            let dial = a.connect(b.local_addr()?, "peerglide.local")?;
            let incoming = b.accept().await.context("closed")?;
            Ok(tokio::try_join!(dial, incoming.into_future())?)
        }

        for case in ["unrelated", "decline", "copy"] {
            let fixture = Fixture::new()?;
            let source = fixture.0.join("item.bin");
            let directory = fixture.0.join("out");
            fs::write(&source, b"fixture")?;
            fs::create_dir(&directory)?;
            let a = Identity::generate()?;
            let b = Identity::generate()?;
            let bind = "127.0.0.1:0".parse()?;
            let left = crate::endpoint(bind, &a, &b.certificate)?;
            let right = crate::endpoint(bind, &b, &a.certificate)?;
            let src = layout_reservation::endpoint(bind, &a, &b.certificate)?;
            let dst = layout_reservation::endpoint(bind, &b, &a.certificate)?;
            let (input, peer) = pair(&left, &right).await?;
            let (x, y) = pair(&src, &dst).await?;
            let hover = Hover {
                format: drag_intent::Format::File,
                drag_generation: 1,
                layout_generation: 2,
            };
            let (notify, ready) = oneshot::channel();
            let send = drag_intent::track_hover(x, &input, &b.certificate, hover, notify);
            let release = async {
                ensure!(ready.await?.send(hover).is_ok());
                Ok::<_, anyhow::Error>(())
            };
            let receive = drag_intent::await_drop(y, &peer, &a.certificate, hover, || Some(hover));
            let (sent, received, ()) = tokio::try_join!(send, receive, release)?;
            let pin = b.certificate.clone();
            let mut receiver = start_drop(
                Request::Receive {
                    bind: data::ReceiveBind::Explicit(bind),
                    budget: 1024,
                },
                b,
                a.certificate.clone().into(),
                Arc::new(|| {}),
                received,
                hover,
            )?;
            let Event::Listening(target) = next_async(&mut receiver).await? else {
                anyhow::bail!("missing listener");
            };
            let request = Request::Send {
                target,
                source,
                resume_id: None,
                prepare_handoff: false,
            };
            if case == "unrelated" {
                let _other = start(request, a, pin, Arc::new(|| {}))?;
                assert!(matches!(next_async(&mut receiver).await?, Event::Failed));
                assert!(fs::read_dir(directory)?.next().is_none());
                continue;
            }
            let mut sender = start_drop(request, a, pin.into(), Arc::new(|| {}), sent, hover)?;
            let Event::Prepared(id, _) = next_async(&mut sender).await? else {
                anyhow::bail!("missing prepared transfer");
            };
            let Event::Offer(offer) = next_async(&mut receiver).await? else {
                anyhow::bail!("missing offer");
            };
            assert_eq!(offer.id, id);
            assert!(fs::read_dir(&directory)?.next().is_none());
            let (decision, expected) = if case == "copy" {
                (
                    Decision::Accept {
                        directory: directory.clone(),
                        resume: false,
                    },
                    FileOutcome::Committed,
                )
            } else {
                (Decision::Decline, FileOutcome::Declined)
            };
            receiver.decide(decision)?;
            let Event::Sent { outcome, .. } = next_async(&mut sender).await? else {
                anyhow::bail!("missing outcome");
            };
            assert_eq!(outcome, expected);
            if case == "copy" {
                assert_eq!(fs::read(directory.join("item.bin"))?, b"fixture");
            } else {
                assert!(fs::read_dir(directory)?.next().is_none());
            }
        }
        Ok(())
    }

    async fn next_async(job: &mut Job) -> Result<Event> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(event) = job.poll() {
                    return event;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .context("file worker did not report its next state")
    }

    fn loopback(stop: bool, dial: SocketAddr, mapped: bool, automatic: bool) -> Result<()> {
        let fixture = Fixture::new()?;
        let source = fixture.0.join("shared.bin");
        let destination = fixture.0.join("received");
        let content = b"private file test";
        fs::write(&source, content)?;
        fs::create_dir(&destination)?;
        let left = Identity::generate()?;
        let right = Identity::generate()?;
        let left_pin = left.certificate.clone();
        let right_pin = right.certificate.clone();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        let bind = if automatic {
            data::ReceiveBind::Automatic(0)
        } else {
            data::ReceiveBind::Explicit(dial)
        };
        let mut receiver = start(
            Request::Receive { bind, budget: 1024 },
            right,
            left_pin,
            wake.clone(),
        )?;
        let Event::Listening(bound) = next(&mut receiver)? else {
            anyhow::bail!("receiver did not listen");
        };
        let address = SocketAddr::new(dial.ip(), bound.port());
        if automatic {
            data::attempt_untrusted_handshake(address, &right_pin)?;
        }
        let target = match (address, mapped) {
            (SocketAddr::V4(v4), true) => (v4.ip().to_ipv6_mapped(), v4.port()).into(),
            _ => address,
        };
        let mut sender = start(
            Request::Send {
                target,
                source,
                resume_id: None,
                prepare_handoff: true,
            },
            left,
            right_pin,
            wake,
        )?;
        let Event::Prepared(id, _) = next(&mut sender)? else {
            anyhow::bail!("sender did not prepare");
        };
        let Event::Offer(offer) = next(&mut receiver)? else {
            anyhow::bail!("receiver did not get an offer");
        };
        assert_eq!(id, offer.id);
        assert_eq!(offer.size, content.len() as u64);
        assert!(fs::read_dir(&destination)?.next().is_none());

        if stop {
            receiver.stop();
            assert!(receiver
                .decide(Decision::Accept {
                    directory: destination.clone(),
                    resume: false,
                })
                .is_err());
            assert!(matches!(next(&mut receiver)?, Event::Stopped));
            assert!(matches!(next(&mut sender)?, Event::Failed));
            assert!(fs::read_dir(destination)?.next().is_none());
            return Ok(());
        }
        receiver.decide(Decision::Accept {
            directory: destination.clone(),
            resume: false,
        })?;
        assert!(matches!(
            next(&mut sender)?,
            Event::Sent {
                outcome: FileOutcome::Committed,
                handoff: Some(_),
            }
        ));
        let Event::Received {
            result:
                ReceiveResult {
                    outcome: FileOutcome::Committed,
                    report_queued: true,
                    ..
                },
            bind,
        } = next(&mut receiver)?
        else {
            anyhow::bail!("receiver did not publish the verified file");
        };
        assert_eq!(bind.port(), address.port());
        assert_eq!(bind.is_ipv4(), address.is_ipv4());
        if automatic {
            assert!(bind.ip().is_unspecified());
        } else {
            assert_eq!(bind, address);
        }
        let progress = receiver.progress().context("missing verified progress")?;
        assert!(progress.verified_locally);
        assert_eq!(progress.bytes, progress.total);
        assert_eq!(fs::read(destination.join("shared.bin"))?, content);
        Ok(())
    }
}
