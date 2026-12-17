//! Strict preflight for a single non-trickled UDP video description.
//! The native adapter must still check the parsed WebRTC session before use.
use super::{ANSWER, OFFER};
use anyhow::{bail, ensure, Result};
use std::net::IpAddr;

fn local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local() || v4.is_loopback(),
        IpAddr::V6(v6) => v6.is_unique_local() || v6.is_loopback(),
    }
}

fn host(value: &str, remote: Option<IpAddr>) -> Result<()> {
    let ip: IpAddr = value
        .parse()
        .map_err(|_| anyhow::anyhow!("invalid media address"))?;
    ensure!(local(ip) && remote.is_none_or(|peer| ip == peer));
    Ok(())
}

fn candidate(value: &str, remote: Option<IpAddr>) -> Result<()> {
    let mut fields = value.split(' ');
    ensure!(fields.next().is_some_and(|s| !s.is_empty()));
    ensure!(fields.next() == Some("1"));
    ensure!(matches!(fields.next(), Some("udp" | "UDP")));
    ensure!(fields.next().is_some_and(|s| s.parse::<u32>().is_ok()));
    host(fields.next().unwrap_or_default(), remote)?;
    let port = fields.next().and_then(|s| s.parse::<u16>().ok());
    ensure!(port.is_some_and(|p| p != 0));
    ensure!(fields.next() == Some("typ") && fields.next() == Some("host"));
    while let Some(key) = fields.next() {
        ensure!(matches!(
            key,
            "generation" | "network-id" | "network-cost" | "ufrag"
        ));
        ensure!(fields.next().is_some_and(|s| !s.is_empty()));
    }
    Ok(())
}

fn fingerprint(value: &str) -> bool {
    let mut pairs = value.split(':');
    let mut nonzero = false;
    for _ in 0..32 {
        let Some(pair) = pairs.next() else {
            return false;
        };
        if pair.len() != 2 || !pair.bytes().all(|b| b.is_ascii_hexdigit()) {
            return false;
        }
        nonzero |= pair != "00";
    }
    nonzero && pairs.next().is_none()
}

fn credential(value: &str, minimum: usize) -> bool {
    (minimum..=256).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
}

pub(super) fn validate(bytes: &[u8], role: u8, remote: Option<IpAddr>) -> Result<()> {
    let text = std::str::from_utf8(bytes).map_err(|_| anyhow::anyhow!("invalid media text"))?;
    ensure!(text.starts_with("v=0\r\n") && text.ends_with("\r\n"));
    let mut video = false;
    let mut direction = false;
    let mut hash = false;
    let mut user = false;
    let mut password = false;
    let mut hosts = 0;
    let mut h264 = false;
    for line in text.split_terminator("\r\n") {
        ensure!(line.bytes().all(|b| b == b' ' || b.is_ascii_graphic()));
        ensure!(line.len() >= 2 && line.as_bytes()[1] == b'=');
        if let Some(media) = line.strip_prefix("m=") {
            ensure!(!video);
            let mut fields = media.split(' ');
            ensure!(fields.next() == Some("video"));
            let port = fields.next().and_then(|s| s.parse::<u16>().ok());
            ensure!(port.is_some_and(|p| p != 0));
            ensure!(fields.next() == Some("UDP/TLS/RTP/SAVPF"));
            ensure!(fields.next().is_some());
            video = true;
        } else if let Some(connection) = line.strip_prefix("c=") {
            let addr = connection
                .strip_prefix("IN IP4 ")
                .or_else(|| connection.strip_prefix("IN IP6 "));
            match addr {
                Some("0.0.0.0" | "::") => (),
                Some(ip) => host(ip, remote)?,
                None => bail!("invalid media connection"),
            }
        } else if let Some(attribute) = line.strip_prefix("a=") {
            let (key, value) = attribute.split_once(':').unwrap_or((attribute, ""));
            ensure!(key.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'));
            match key {
                "sendonly" | "recvonly" | "inactive" | "sendrecv" => {
                    ensure!(video && !direction && key == attribute);
                    ensure!(matches!(
                        (role, key),
                        (OFFER, "sendonly") | (ANSWER, "recvonly")
                    ));
                    direction = true;
                }
                "fingerprint" => {
                    let digest = value.strip_prefix("sha-256 ");
                    ensure!(!hash && digest.is_some_and(fingerprint));
                    hash = true;
                }
                "ice-ufrag" => {
                    ensure!(!user && credential(value, 4));
                    user = true;
                }
                "ice-pwd" => {
                    ensure!(!password && credential(value, 22));
                    password = true;
                }
                "candidate" => {
                    ensure!(video && hosts < 8);
                    candidate(value, remote)?;
                    hosts += 1;
                }
                "rtpmap" => h264 |= video && value.ends_with(" H264/90000"),
                "remote-candidates" | "sctp-port" | "sctpmap" | "crypto" => {
                    bail!("unsupported media attribute")
                }
                _ => (),
            }
        }
    }
    ensure!(video && direction && hash && user && password && hosts != 0 && h264);
    Ok(())
}

#[cfg(test)]
pub(super) fn fixture(role: u8) -> Vec<u8> {
    let direction = if role == OFFER {
        "sendonly"
    } else {
        "recvonly"
    };
    let hash = ["AB"; 32].join(":");
    format!(
        "v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n\
         m=video 40000 UDP/TLS/RTP/SAVPF 96\r\nc=IN IP4 127.0.0.1\r\n\
         a=ice-ufrag:abcd\r\na=ice-pwd:abcdefghijklmnopqrstuv\r\n\
         a=fingerprint:sha-256 {hash}\r\na={direction}\r\na=rtpmap:96 H264/90000\r\n\
         a=candidate:1 1 udp 123 127.0.0.1 40000 typ host\r\n"
    )
    .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_additional_tracks_wrong_direction_and_third_party_candidates() {
        let offer = String::from_utf8(fixture(OFFER)).unwrap();
        let peer = Some("127.0.0.1".parse().unwrap());
        assert!(validate(offer.as_bytes(), OFFER, peer).is_ok());
        assert!(validate(offer.as_bytes(), ANSWER, peer).is_err());
        for (from, to) in [
            ("sendonly", "sendrecv"),
            ("sha-256", "sha-1"),
            ("H264", "VP8"),
            ("typ host", "typ relay"),
            ("123 127.0.0.1", "123 127.0.0.2"),
            ("123 127.0.0.1", "123 8.8.8.8"),
            ("123 127.0.0.1", "123 example.com"),
            ("ice-ufrag:abcd", "ice-ufrag:a"),
            ("ice-pwd:", "ice-pwd:short\r\na=ice-pwd:"),
            ("a=sendonly", "a=sendonly\r\na=recvonly"),
            ("a=sendonly", "a=sendonly\r\nm=audio 9 UDP/TLS/RTP/SAVPF 0"),
            (
                "a=sendonly",
                "a=sendonly\r\nm=application 9 UDP/DTLS/SCTP data",
            ),
        ] {
            let invalid = offer.replace(from, to);
            assert!(validate(invalid.as_bytes(), OFFER, peer).is_err());
        }
    }
}
