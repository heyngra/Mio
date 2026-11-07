use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pairing {
    pub id: String,
    pub name: String,
    pub hash: String,
    pub added: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ToDevd {
    Hello {
        cert: Option<String>,
        key: Option<String>,
        paired: Vec<Pairing>,
        #[serde(default)]
        control: bool,
    },
    Paired {
        paired: Vec<Pairing>,
    },
    Answer {
        id: u64,
        ok: bool,
    },
    Reply {
        id: u64,
        data: serde_json::Value,
    },
    Control {
        on: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ToApp {
    SaveCert {
        cert: String,
        key: String,
    },
    AskPair {
        id: u64,
        name: String,
        code: String,
    },
    Cancel {
        id: u64,
    },
    AddPairing {
        pairing: Pairing,
    },
    AskControl {
        id: u64,
        name: String,
        code: String,
    },
    SetControl {
        on: bool,
    },
    Query {
        id: u64,
        what: String,
        #[serde(default)]
        arg: serde_json::Value,
    },
}

pub fn line<T: Serialize>(message: &T) -> String {
    let mut s = serde_json::to_string(message).unwrap_or_default();
    s.push('\n');
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_round_trip_as_lines() {
        let m = ToApp::AskPair {
            id: 3,
            name: "pc".into(),
            code: "012345".into(),
        };
        let l = line(&m);
        assert!(l.ends_with('\n'));
        assert!(l.contains(r#""t":"ask_pair""#));
        assert_eq!(serde_json::from_str::<ToApp>(l.trim()).unwrap(), m);
        let h: ToDevd =
            serde_json::from_str(r#"{"t":"hello","cert":null,"key":null,"paired":[]}"#).unwrap();
        assert_eq!(
            h,
            ToDevd::Hello {
                cert: None,
                key: None,
                paired: vec![],
                control: false,
            }
        );
    }
}
