//! Optional v5 input-session features. Offers confer no input authorization.
use crate::{encode, InputCapabilities, MAX_FRAME, VERSION};
use serde::{Deserialize, Serialize};

const DIAGNOSTICS: u8 = 2;
const SHARED_KEYBOARD: u8 = 1;
const POINTER_STOP: u8 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Offers {
    pub diagnostics: bool,
    pub shared_keyboard: bool,
    pub pointer_stop: bool,
}

impl Offers {
    pub fn mutually_offered(self, peer: Self) -> Self {
        Self {
            diagnostics: self.diagnostics && peer.diagnostics,
            shared_keyboard: self.shared_keyboard && peer.shared_keyboard,
            pointer_stop: self.pointer_stop && peer.pointer_stop,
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
        #[serde(skip_serializing_if = "Option::is_none")]
        pointer_stop: Option<u8>,
    },
}

#[derive(Deserialize)]
enum Flags {
    Hello {
        peer_diagnostics: Option<u8>,
        shared_keyboard: Option<u8>,
        pointer_stop: Option<u8>,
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
        pointer_stop: offers.pointer_stop.then_some(POINTER_STOP),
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
            pointer_stop,
        }) => Offers {
            diagnostics: peer_diagnostics == Some(DIAGNOSTICS),
            shared_keyboard: shared_keyboard == Some(SHARED_KEYBOARD),
            pointer_stop: pointer_stop == Some(POINTER_STOP),
        },
        Err(_) => Offers::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{decode, Message};

    #[test]
    fn pointer_stop_requires_mutual_support_independent_of_keyboard() {
        let caps = InputCapabilities::new(&[4], true, 7, true).unwrap();
        let flags = |bits: u8| Offers {
            diagnostics: false,
            shared_keyboard: bits & 1 != 0,
            pointer_stop: bits & 2 != 0,
        };
        for local in 0..4 {
            for peer in 0..4 {
                let frame = encode_hello(&caps, flags(peer)).unwrap();
                assert!(matches!(
                    decode::<Message>(&frame),
                    Ok(Message::Hello { .. })
                ));
                assert_eq!(
                    flags(local).mutually_offered(offers(&frame)),
                    flags(local & peer)
                );
            }
        }
        assert!(!offers(br#"{"Hello":{"pointer_stop":2}}"#).pointer_stop);
    }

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
                    pointer_stop: false,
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
                        pointer_stop: false,
                    };
                    assert_eq!(
                        local.mutually_offered(peer),
                        Offers {
                            diagnostics: false,
                            shared_keyboard: shared_keyboard && peer_keyboard,
                            pointer_stop: false,
                        }
                    );
                }
            }
        }
        assert!(!offers(br#"{"Hello":{"shared_keyboard":2}}"#).shared_keyboard);
    }
}
