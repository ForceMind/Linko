//! File reservation control on the inherited local worker pipes only.
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;

pub const MAX_LIFETIME_MS: u32 = 60_000;
pub const PROOF_HEX: usize = 160;
const POINT_SCALE: u32 = 1_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryPoint([u32; 2]);

impl EntryPoint {
    pub fn new(x: f64, y: f64) -> Option<Self> {
        [x, y]
            .into_iter()
            .all(|value| (0.0..=1.0).contains(&value))
            .then(|| Self([x, y].map(|value| (value * f64::from(POINT_SCALE)).round() as u32)))
    }

    pub fn coordinates(self) -> (f64, f64) {
        let [x, y] = self
            .0
            .map(|value| f64::from(value) / f64::from(POINT_SCALE));
        (x, y)
    }
}

// This value may carry a short-lived proof. Do not derive Debug or use it in
// diagnostics. The worker receives it only through the bounded private stdin.
pub enum Command {
    Inspect,
    NamedHover {
        session: u32,
        request: u32,
        name: String,
    },
    Hover {
        session: u32,
        request: u32,
        sending: bool,
    },
    Dropped {
        session: u32,
        request: u32,
    },
    ExpectCopy {
        session: u32,
        request: u32,
    },
    PrepareCopy {
        session: u32,
        request: u32,
    },
    Arm {
        session: u32,
        request: u32,
        bind: SocketAddr,
        lifetime_ms: u32,
        proof: String,
    },
    Send {
        session: u32,
        request: u32,
        target: SocketAddr,
        lifetime_ms: u32,
        proof: String,
    },
    Ready {
        session: u32,
        request: u32,
        lease: u64,
    },
    PrepareTarget {
        session: u32,
        request: u32,
        lease: u64,
        entry: EntryPoint,
    },
    TargetStarted {
        session: u32,
        request: u32,
        lease: u64,
    },
    TargetDropReady {
        session: u32,
        request: u32,
        lease: u64,
    },
    Cancel {
        session: u32,
        request: u32,
    },
}

impl Command {
    pub fn parse(line: &str) -> Option<Self> {
        if let Some(body) = line.strip_prefix("fd named ") {
            let body = body.strip_suffix('\n').unwrap_or(body);
            let mut fields = body.splitn(3, ' ');
            let session = identifier(fields.next()?)?;
            let request = identifier(fields.next()?)?;
            let name = fields.next()?;
            return (line.len() <= 256 && bounded_name(name)).then(|| Self::NamedHover {
                session,
                request,
                name: name.to_owned(),
            });
        }
        if line.len() > 256 || !line.is_ascii() {
            return None;
        }
        let mut fields = line.split_ascii_whitespace();
        if fields.next()? != "fd" {
            return None;
        }
        let command = match fields.next()? {
            "inspect" => Self::Inspect,
            direction @ ("hover" | "listen-hover") => Self::Hover {
                session: identifier(fields.next()?)?,
                request: identifier(fields.next()?)?,
                sending: direction == "hover",
            },
            "dropped" => Self::Dropped {
                session: identifier(fields.next()?)?,
                request: identifier(fields.next()?)?,
            },
            "expect-copy" => Self::ExpectCopy {
                session: identifier(fields.next()?)?,
                request: identifier(fields.next()?)?,
            },
            "prepare-copy" => Self::PrepareCopy {
                session: identifier(fields.next()?)?,
                request: identifier(fields.next()?)?,
            },
            direction @ ("arm" | "send") => {
                let session = identifier(fields.next()?)?;
                let request = identifier(fields.next()?)?;
                let lifetime_ms = fields.next()?.parse().ok()?;
                let address = fields.next()?.parse().ok()?;
                let proof = fields.next()?;
                if !(1..=MAX_LIFETIME_MS).contains(&lifetime_ms)
                    || proof.len() != PROOF_HEX
                    || !proof
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                {
                    return None;
                }
                if direction == "arm" {
                    Self::Arm {
                        session,
                        request,
                        bind: address,
                        lifetime_ms,
                        proof: proof.to_owned(),
                    }
                } else {
                    Self::Send {
                        session,
                        request,
                        target: address,
                        lifetime_ms,
                        proof: proof.to_owned(),
                    }
                }
            }
            "ready" => Self::Ready {
                session: identifier(fields.next()?)?,
                request: identifier(fields.next()?)?,
                lease: hex_id(fields.next()?, 16)?,
            },
            "prepare-target" => {
                let session = identifier(fields.next()?)?;
                let request = identifier(fields.next()?)?;
                let lease = hex_id(fields.next()?, 16)?;
                let x: u32 = fields.next()?.parse().ok()?;
                let y: u32 = fields.next()?.parse().ok()?;
                if x > POINT_SCALE || y > POINT_SCALE {
                    return None;
                }
                Self::PrepareTarget {
                    session,
                    request,
                    lease,
                    entry: EntryPoint([x, y]),
                }
            }
            "target-started" => Self::TargetStarted {
                session: identifier(fields.next()?)?,
                request: identifier(fields.next()?)?,
                lease: hex_id(fields.next()?, 16)?,
            },
            "target-drop-ready" => Self::TargetDropReady {
                session: identifier(fields.next()?)?,
                request: identifier(fields.next()?)?,
                lease: hex_id(fields.next()?, 16)?,
            },
            "cancel" => Self::Cancel {
                session: identifier(fields.next()?)?,
                request: identifier(fields.next()?)?,
            },
            _ => return None,
        };
        fields.next().is_none().then_some(command)
    }

    pub fn line(&self) -> String {
        match self {
            Self::Inspect => "fd inspect".into(),
            Self::NamedHover {
                session,
                request,
                name,
            } => format!("fd named {session:x} {request:x} {name}"),
            Self::Hover {
                session,
                request,
                sending,
            } => {
                let verb = if *sending { "hover" } else { "listen-hover" };
                format!("fd {verb} {session:x} {request:x}")
            }
            Self::Dropped { session, request } => format!("fd dropped {session:x} {request:x}"),
            Self::ExpectCopy { session, request } => {
                format!("fd expect-copy {session:x} {request:x}")
            }
            Self::PrepareCopy { session, request } => {
                format!("fd prepare-copy {session:x} {request:x}")
            }
            Self::Arm {
                session,
                request,
                bind,
                lifetime_ms,
                proof,
            } => {
                format!("fd arm {session:x} {request:x} {lifetime_ms} {bind} {proof}")
            }
            Self::Send {
                session,
                request,
                target,
                lifetime_ms,
                proof,
            } => format!("fd send {session:x} {request:x} {lifetime_ms} {target} {proof}"),
            Self::Ready {
                session,
                request,
                lease,
            } => format!("fd ready {session:x} {request:x} {lease:x}"),
            Self::PrepareTarget {
                session,
                request,
                lease,
                entry,
            } => {
                let [x, y] = entry.0;
                format!("fd prepare-target {session:x} {request:x} {lease:x} {x} {y}")
            }
            Self::TargetStarted {
                session,
                request,
                lease,
            } => {
                format!("fd target-started {session:x} {request:x} {lease:x}")
            }
            Self::TargetDropReady {
                session,
                request,
                lease,
            } => {
                format!("fd target-drop-ready {session:x} {request:x} {lease:x}")
            }
            Self::Cancel { session, request } => format!("fd cancel {session:x} {request:x}"),
        }
    }
}

fn identifier(field: &str) -> Option<u32> {
    u32::try_from(hex_id(field, 8)?).ok()
}

fn hex_id(field: &str, limit: usize) -> Option<u64> {
    if field.len() > limit
        || !field
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return None;
    }
    let value = u64::from_str_radix(field, 16).ok()?;
    (value != 0).then_some(value)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Session,
    HoverReady,
    DeferredReady,
    DeferredPending,
    CopyPending,
    CopyReleased,
    Armed,
    Rejected,
    Cancelled,
    Matched,
    Claimed,
    SourceArmed,
    SourceCommitted,
    SourceReleased,
    TargetDown,
    TargetDrop,
    TargetReleased,
}

fn bounded_name(name: &str) -> bool {
    (1..=200).contains(&name.len())
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(char::is_control)
}

#[derive(Clone, PartialEq, Eq)]
pub struct PrivateName(pub String);

impl std::fmt::Debug for PrivateName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[private]")
    }
}

pub const NAME_PREFIX: &str = "fd-name ";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    #[serde(skip)]
    pub name: Option<PrivateName>,
    version: u8,
    kind: Kind,
    pub session: u32,
    pub request: u32,
    pub state: State,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lease: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_id: Option<[u8; 16]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Kind {
    #[serde(rename = "file_drop")]
    FileDrop,
}

impl Event {
    pub fn new(session: u32, request: u32, state: State, lease: Option<u64>) -> Self {
        Self {
            name: None,
            version: 1,
            kind: Kind::FileDrop,
            session,
            request,
            state,
            lease,
            port: None,
            copy_id: None,
        }
    }

    pub fn armed(session: u32, request: u32, port: u16) -> Self {
        Self {
            port: Some(port),
            ..Self::new(session, request, State::Armed, None)
        }
    }

    pub fn parse(line: &str) -> Option<Self> {
        let (line, name) = if let Some(record) = line.strip_prefix(NAME_PREFIX) {
            let (json, name) = record.split_once(' ')?;
            if !bounded_name(name) {
                return None;
            }
            (json, Some(PrivateName(name.to_owned())))
        } else {
            (line, None)
        };
        if line.len() > 256 {
            return None;
        }
        let mut parsed = serde_json::from_str::<Self>(line).ok()?;
        if (parsed.state == State::DeferredPending) != name.is_some() {
            return None;
        }
        parsed.name = name;
        Some(parsed).filter(|event| {
            event.version == 1
                && matches!(
                    event.state,
                    State::CopyPending | State::CopyReleased | State::DeferredPending
                ) == event.copy_id.is_some()
                && event.session != 0
                && (event.request == 0) == (event.state == State::Session)
                && match event.state {
                    State::Matched
                    | State::Claimed
                    | State::SourceCommitted
                    | State::SourceReleased
                    | State::TargetDown
                    | State::TargetDrop
                    | State::TargetReleased => {
                        event.lease.is_some_and(|lease| lease != 0) && event.port.is_none()
                    }
                    State::Armed => {
                        event.lease.is_none() && event.port.is_some_and(|port| port != 0)
                    }
                    _ => event.lease.is_none() && event.port.is_none(),
                }
        })
    }

    pub fn line(&self) -> String {
        let json = serde_json::to_string(self).expect("finite file reservation event");
        match &self.name {
            Some(name) => format!("{NAME_PREFIX}{json} {}", name.0),
            None => json,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_basename_round_trip_preserves_spaces_and_rejects_paths() {
        for name in ["报告  😀.tar.gz", "README", "a.b.CSV", &"x".repeat(200)] {
            let command = Command::NamedHover {
                session: u32::MAX,
                request: u32::MAX,
                name: name.to_owned(),
            };
            let line = command.line();
            assert!(line.len() < 256);
            assert_eq!(Command::parse(&format!("{line}\n")).unwrap().line(), line);
            let mut event = Event::new(u32::MAX, u32::MAX, State::DeferredPending, None);
            event.name = Some(PrivateName(name.to_owned()));
            event.copy_id = Some([255; 16]);
            assert!(!format!("{event:?}").contains(name));
            assert_eq!(Event::parse(&event.line()), Some(event));
        }
        for bad in [
            "../b",
            "C:\\temp",
            "x\rstop",
            "two\nlines",
            &"x".repeat(201),
        ] {
            assert!(Command::parse(&format!("fd named 1 2 {bad}")).is_none());
        }
    }

    #[test]
    fn hover_commands_never_include_a_path_or_a_transfer_id() {
        for line in ["fd hover 1 2", "fd listen-hover 1 2", "fd dropped 1 2"] {
            assert_eq!(Command::parse(line).unwrap().line(), line);
            assert!(Command::parse(&format!("{line} file")).is_none());
        }
        let mut event = Event::new(1, 2, State::CopyReleased, None);
        assert!(Event::parse(&event.line()).is_none());
        event.copy_id = Some([255; 16]);
        assert_eq!(Event::parse(&event.line()), Some(event.clone()));
        event.state = State::HoverReady;
        assert!(Event::parse(&event.line()).is_none());
    }

    #[test]
    fn file_drop_commands_are_bounded_and_accept_only_current_shape() {
        let arm = Command::Arm {
            session: u32::MAX,
            request: u32::MAX,
            bind: "[ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff%4294967295]:65535"
                .parse()
                .unwrap(),
            lifetime_ms: MAX_LIFETIME_MS,
            proof: "ab".repeat(80),
        };
        let line = arm.line();
        assert!(line.len() < 256);
        assert!(matches!(Command::parse(&line), Some(Command::Arm { .. })));
        assert!(matches!(
            Command::parse(&line.replacen("fd arm ", "fd send ", 1)),
            Some(Command::Send { .. })
        ));
        assert!(Command::parse(&format!("{line} extra")).is_none());
        assert!(Command::parse(&line.replace("60000", "60001")).is_none());
        assert!(Command::parse(&line.replace("ab", "AB")).is_none());
        assert!(Command::parse("fd cancel 0 1").is_none());
        let ready = Command::Ready {
            session: 1,
            request: 2,
            lease: u64::MAX,
        };
        assert!(matches!(
            Command::parse(&ready.line()),
            Some(Command::Ready {
                session: 1,
                request: 2,
                lease: u64::MAX
            })
        ));
        assert!(Command::parse("fd ready 1 2 0").is_none());
        assert!(Command::parse("fd ready 1 2 10000000000000000").is_none());
        assert!(Command::parse("fd ready 1 2 AB").is_none());
    }

    #[test]
    fn target_entry_is_local_bounded_and_lease_scoped() {
        let entry = EntryPoint::new(0.25, 0.75).unwrap();
        let command = Command::PrepareTarget {
            session: 1,
            request: 2,
            lease: 3,
            entry,
        };
        assert!(matches!(
            Command::parse(&command.line()),
            Some(Command::PrepareTarget { session: 1, request: 2, lease: 3, entry: decoded })
                if decoded == entry
        ));
        assert_eq!(entry.coordinates(), (0.25, 0.75));
        assert!(EntryPoint::new(f64::NAN, 0.0).is_none());
        assert!(Command::parse("fd prepare-target 1 2 3 0 1000001").is_none());
        assert!(Command::parse("fd target-started 1 2 0").is_none());
    }

    #[test]
    fn only_lease_events_carry_a_lease_and_never_a_proof() {
        let event = Event::new(1, 2, State::Claimed, Some(7));
        assert_eq!(Event::parse(&event.line()), Some(event.clone()));
        assert!(!event.line().contains("proof"));
        let committed = Event::new(1, 2, State::SourceCommitted, Some(7));
        assert_eq!(Event::parse(&committed.line()), Some(committed));
        assert!(Event::parse(&Event::new(1, 2, State::SourceArmed, Some(7)).line()).is_none());
        assert!(Event::parse(&Event::new(1, 2, State::Claimed, None).line()).is_none());
        assert!(Event::parse(&Event::new(1, 2, State::Armed, Some(7)).line()).is_none());
    }
}
