//! Paired file workers running alongside the input lease and native pointer probe.
use super::{encode, exercise, End, Peers};
use crate::{
    session::data_isolation_tests::{wait_for, Fixture, Pair},
    InputReporter,
};
use anyhow::{ensure, Context, Result};
use peerglide_protocol::{Edge, Motion};
use peerglide_transport::file_worker as file;
use std::{fs, io::Write, time::Duration};

// At the existing file pacing limit this leaves about eight seconds of traffic
// per trial. Check the actual verified progress before and after input.
const FILE_SIZE: u64 = 64 * 1024 * 1024;

pub(super) async fn verify(native: bool) -> Result<()> {
    let fixture = Fixture::new()?;
    let (pair, left, right) = Pair::create(&fixture.0)?;
    let peers = Peers::with_identities(right, left)?;
    let source = fixture.0.join("test-transfer.bin");
    fs::File::create(&source)?.set_len(FILE_SIZE)?;

    let expected = digest(&source)?;

    // Files travel left to right. Put the input source on each end in turn.
    for (source_dials, edge, name) in [
        (true, Edge::Right, "input-with-file"),
        (false, Edge::Left, "input-against-file"),
    ] {
        let destination = fixture.0.join(name);
        fs::create_dir(&destination)?;
        let (mut sender, mut receiver) = pair.open_file(&source).await?;
        receiver.decide(file::Decision::Accept {
            directory: destination.clone(),
            resume: false,
        })?;
        let started = advancing_progress(&receiver, 0).await?;
        let end = End::ReleaseDuringTransfer;
        let mut source_status = InputReporter::new(false);
        let mut target_status = InputReporter::new(false);
        let (packet, after_source) = if native {
            let packet = exercise(
                &peers,
                source_dials,
                edge,
                native,
                None,
                end,
                &mut source_status,
            )
            .await
            .context("source control while a file is transferring")?;
            (packet, advancing_progress(&receiver, started).await?)
        } else {
            (
                encode(&Motion {
                    lease: 1,
                    sequence: 1,
                    x: 0.5,
                    y: 0.75,
                })?,
                started,
            )
        };
        exercise(
            &peers,
            source_dials,
            edge,
            native,
            Some(packet),
            end,
            &mut target_status,
        )
        .await
        .context("target control while a file is transferring")?;
        let after_target = advancing_progress(&receiver, after_source).await?;

        // Give the remaining file traffic its own deadline after input recovery.
        let finish = Duration::from_secs(30);
        let (sent, received) = tokio::try_join!(
            wait_for(finish, || sender.poll()),
            wait_for(finish, || receiver.poll()),
        )?;
        ensure!(
            matches!(
                sent,
                file::Event::Sent {
                    outcome: file::FileOutcome::Committed,
                    handoff: None,
                }
            ),
            "file sender did not see the commit receipt"
        );
        let file::Event::Received { result, .. } = received else {
            anyhow::bail!("file receiver did not confirm publication");
        };
        ensure!(
            result.outcome == file::FileOutcome::Committed && result.report_queued,
            "file completion did not reach both owners"
        );
        let file = result.file.context("verified file was not published")?;
        assert_eq!(
            fs::metadata(destination.join(file.name()))?.len(),
            FILE_SIZE
        );
        ensure!(digest(&destination.join(file.name()))? == expected);
        writeln!(
            std::io::stdout().lock(),
            "input with active file transfer: source_dials={source_dials} native={native} start={started} after_source={after_source} after_target={after_target} committed=true digest_verified=true scroll_applied=true"
        )?;
    }
    Ok(())
}

fn digest(path: &std::path::Path) -> Result<blake3::Hash> {
    let mut hasher = blake3::Hasher::new();
    std::io::copy(&mut fs::File::open(path)?, &mut hasher)?;
    Ok(hasher.finalize())
}

async fn advancing_progress(receiver: &file::Job, previous: u64) -> Result<u64> {
    let progress = wait_for(Duration::from_secs(5), || {
        receiver
            .progress()
            .filter(|p| p.verified_locally && p.bytes > previous)
    })
    .await
    .context("no verified file progress while checking input")?;
    ensure!(
        progress.bytes < progress.total,
        "file transfer finished before concurrent input could be observed"
    );
    Ok(progress.bytes)
}
