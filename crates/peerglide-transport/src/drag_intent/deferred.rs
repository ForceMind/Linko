//! Optional file promise negotiation. The server advertises on its own
//! stream. Old senders ignore it and old listeners see an ordinary HOVER.
//! Only a successfully negotiated copy may reserve a v5 drag lease.
use super::*;

pub use peerglide_transfer::valid_name;

const ANONYMOUS_CAPABLE: u8 = 5;
const NAMED_CAPABLE: u8 = 10;
const NAMED_PREPARE: u8 = 11;
const PREPARED: u8 = 7;
const RESERVED: u8 = 8;
const CLAIMED: u8 = 9;
const ADVERTISEMENT: Duration = Duration::from_millis(180);

pub enum Offer {
    Ordinary(Pending),
    Deferred(Proposal),
}

pub struct Proposal(Pending);
pub struct Reserved(Pending);
pub struct Claimed(Pending);

pub async fn announce(
    link: Connection,
    input: &Connection,
    pin: &[u8],
    hover: Hover,
    name: &str,
    still_held: impl FnOnce() -> bool,
) -> Result<Offer> {
    ensure!(hover.format == Format::File && valid_name(name));
    let channel = Channel::new(link, input, pin, hover)?;
    let exchange = async {
        // An old target must never receive a name or create a placeholder.
        let Ok(stream) = tokio::time::timeout(ADVERTISEMENT, channel.link.accept_bi()).await else {
            return negotiate(channel).await.map(Offer::Ordinary);
        };
        let (mut reply, mut capabilities) = stream?;
        require_first(&reply, &capabilities)?;
        let mut ad = [0; 39];
        capabilities.read_exact(&mut ad).await?;
        require_end(&mut capabilities).await?;
        reply.finish()?;
        channel.check(hover)?;
        if ad == channel.record(ANONYMOUS_CAPABLE) {
            return negotiate(channel).await.map(Offer::Ordinary);
        }
        ensure!(ad == channel.record(NAMED_CAPABLE));
        let (mut tx, mut rx) = channel.link.open_bi().await?;
        require_first(&tx, &rx)?;
        channel.check(hover)?;
        ensure!(still_held(), "drag ended before name disclosure");
        tx.write_all(&channel.record(NAMED_PREPARE)).await?;
        tx.write_all(&[u8::try_from(name.len())?]).await?;
        tx.write_all(name.as_bytes()).await?;
        channel.expect(&mut rx, PREPARED).await?;
        Ok(Offer::Deferred(Proposal(Pending { channel, tx, rx })))
    };
    tokio::select! {
        biased;
        _ = input.closed() => anyhow::bail!("input ended"),
        result = tokio::time::timeout(LIFETIME, exchange) => result?,
    }
}

impl Proposal {
    pub async fn reserve(mut self, lease: u64) -> Result<Reserved> {
        ensure!(lease != 0);
        let Pending { channel, tx, rx } = &mut self.0;
        channel.check(channel.hover)?;
        timeout_at(channel.deadline, async {
            tx.write_all(&lease.to_le_bytes()).await?;
            channel.expect(rx, RESERVED).await
        })
        .await??;
        Ok(Reserved(self.0))
    }
}

impl Reserved {
    pub async fn confirm(mut self) -> Result<Claimed> {
        let Pending { channel, rx, .. } = &mut self.0;
        timeout_at(channel.deadline, channel.expect(rx, CLAIMED)).await??;
        Ok(Claimed(self.0))
    }
}

impl Claimed {
    pub async fn release(self, current: Hover) -> Result<Released> {
        self.0.release(current).await
    }
}

/// All three callbacks belong to the receiving worker. Its local GUI must
/// first arm a promise, then accept the exact granted lease, then register
/// an actual OS copy drop. A copy id alone never authorizes a file read.
pub async fn receive<P, C, R>(
    link: Connection,
    input: &Connection,
    pin: &[u8],
    hover: Hover,
    prepare: impl FnOnce([u8; 16], String) -> P,
    claim: impl FnOnce(u64) -> Result<C>,
    register: impl FnOnce([u8; 16], bool) -> R,
) -> Result<Released>
where
    P: std::future::Future<Output = Result<()>>,
    C: std::future::Future<Output = Result<()>>,
    R: std::future::Future<Output = Result<()>>,
{
    ensure!(hover.format == Format::File);
    let channel = Channel::new(link, input, pin, hover)?;
    let exchange = async {
        let (mut ad, _reply) = channel.link.open_bi().await?;
        require_first(&ad, &_reply)?;
        ad.write_all(&channel.record(NAMED_CAPABLE)).await?;
        ad.finish()?;
        let (mut tx, mut rx) = channel.link.accept_bi().await?;
        require_first(&tx, &rx)?;
        let mut first = [0; 39];
        rx.read_exact(&mut first).await?;
        channel.check(hover)?;
        let deferred = first == channel.record(NAMED_PREPARE);
        if deferred {
            let mut length = [0; 1];
            rx.read_exact(&mut length).await?;
            ensure!((1..=200).contains(&length[0]));
            let mut bytes = vec![0; usize::from(length[0])];
            rx.read_exact(&mut bytes).await?;
            let name = std::str::from_utf8(&bytes)?;
            ensure!(valid_name(name));
            channel.check(hover)?;
            prepare(channel.copy_id(), name.to_owned()).await?;
            channel.check(hover)?;
            tx.write_all(&channel.record(PREPARED)).await?;
            let mut raw = [0; 8];
            rx.read_exact(&mut raw).await?;
            let lease = u64::from_le_bytes(raw);
            ensure!(lease != 0);
            channel.check(hover)?;
            let confirmed = claim(lease)?;
            tx.write_all(&channel.record(RESERVED)).await?;
            confirmed.await?;
            channel.check(hover)?;
            tx.write_all(&channel.record(CLAIMED)).await?;
        } else {
            ensure!(first == channel.record(HOVER));
            tx.write_all(&channel.record(READY)).await?;
        }
        channel.expect(&mut rx, RELEASE).await?;
        require_end(&mut rx).await?;
        register(channel.copy_id(), deferred).await?;
        channel.check(hover)?;
        tx.write_all(&channel.record(CONFIRMED)).await?;
        tx.finish()?;
        channel.check(hover)
    };
    tokio::select! {
        biased;
        _ = input.closed() => anyhow::bail!("input ended"),
        _ = channel.link.closed() => anyhow::bail!("drag ended"),
        result = timeout_at(channel.deadline, exchange) => result??,
    }
    Ok(Released {
        channel,
        source: false,
    })
}
