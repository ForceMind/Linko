//! Optional v5 input-session features. Offers confer no input authorization.
use crate::{encode, InputCapabilities, MAX_FRAME, VERSION};
use serde::{Deserialize, Serialize};

const DIAGNOSTICS: u8 = 2;
const SHARED_KEYBOARD: u8 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Offers {
    pub diagnostics: bool,
    pub shared_keyboard: bool,
}

impl Offers {
    pub fn mutually_offered(self, peer: Self) -> Self {
        Self {
            diagnostics: self.diagnostics && peer.diagnostics,
            shared_keyboard: self.shared_keyboard && peer.shared_keyboard,
        }
    }
}

#[derive(Serialize)]
enum Hello<'a> {
    Hello {
        version: u16,
        capabilities: &'a InputCapabilities,
        #[serde(skip_serializing_if = "Option::is_none")]
        peer_diagnostics: Option<u8>,
        #[serde(skip_serializing_if = "Option::is_none")]
        shared_keyboard: Option<u8>,
    },
}

#[derive(Deserialize)]
enum Flags {
    Hello {
        peer_diagnostics: Option<u8>,
        shared_keyboard: Option<u8>,
    },
}

pub fn encode_hello(
    capabilities: &InputCapabilities,
    offers: Offers,
) -> Result<Vec<u8>, serde_json::Error> {
    encode(&Hello::Hello {
        version: VERSION,
        capabilities,
        peer_diagnostics: offers.diagnostics.then_some(DIAGNOSTICS),
        shared_keyboard: offers.shared_keyboard.then_some(SHARED_KEYBOARD),
    })
}

/// Use after verifying the ordinary Hello and the authenticated connection.
pub fn offers(frame: &[u8]) -> Offers {
    if frame.len() > MAX_FRAME {
        return Offers::default();
    }
    match serde_json::from_slice::<Flags>(frame) {
        Ok(Flags::Hello {
            peer_diagnostics,
            shared_keyboard,
        }) => Offers {
            diagnostics: peer_diagnostics == Some(DIAGNOSTICS),
            shared_keyboard: shared_keyboard == Some(SHARED_KEYBOARD),
        },
        Err(_) => Offers::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{decode, Message};

    #[test]
    fn extensions_are_independent_and_remain_ordinary_v5_hellos() {
        let caps = InputCapabilities::new(&[4, 0xe0], true, 7, true).unwrap();
        assert_eq!(
            encode_hello(&caps, Offers::default()).unwrap(),
            encode(&Message::Hello {
                version: VERSION,
                capabilities: caps.clone(),
            })
            .unwrap()
        );
        for diagnostics in [false, true] {
            for shared_keyboard in [false, true] {
                let local = Offers {
                    diagnostics,
                    shared_keyboard,
                };
                let frame = encode_hello(&caps, local).unwrap();
                let Message::Hello {
                    version: VERSION,
                    capabilities,
                } = decode::<Message>(&frame).unwrap()
                else {
                    panic!("extension must remain an ordinary v5 Hello");
                };
                assert!(capabilities == caps);
                assert_eq!(offers(&frame), local);
                for peer_keyboard in [false, true] {
                    let peer = Offers {
                        diagnostics: !diagnostics,
                        shared_keyboard: peer_keyboard,
                    };
                    assert_eq!(
                        local.mutually_offered(peer),
                        Offers {
                            diagnostics: false,
                            shared_keyboard: shared_keyboard && peer_keyboard,
                        }
                    );
                }
            }
        }
        assert!(!offers(br#"{"Hello":{"shared_keyboard":2}}"#).shared_keyboard);
    }
}
