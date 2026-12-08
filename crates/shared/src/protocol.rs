use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

use crate::schema::{BlockProfile, EffectiveRule};

const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// Messages sent from `blocker-svc` -> `blocker-nmh` -> browser extension.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HbServerMessage {
    Ping {
        nonce: String,
        rules_version: u64,
    },
    Sync {
        rules_version: u64,
        rules: Option<EffectiveRule>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_secret: Option<String>,
    },
}

/// Messages sent from browser extension -> `blocker-nmh` -> `blocker-svc`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HbClientMessage {
    Hello {
        ext_id: String,
        rules_version: u64,
        #[serde(default)]
        root_browser_pid: u32,
        #[serde(default)]
        browser_exe: String,
    },
    Pong {
        nonce: String,
        ext_id: String,
        rules_version: u64,
        #[serde(default)]
        root_browser_pid: u32,
        #[serde(default)]
        browser_exe: String,
        hmac: String,
        #[serde(default)]
        youtube_active: bool,
    },
}

/// Requests sent from `blocker-ctl` / `blocker-ui` -> `blocker-svc` over `\\.\pipe\BlockerAdmin`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AdminRequest {
    GetStatus,
    UpsertBlock { block: BlockProfile },
    DeleteBlock { block_id: String },
    ExtendBlock { block_id: String, add_seconds: u64 },
    RequestUnlockChallenge { block_id: String },
    SubmitUnlockChallenge { block_id: String, response: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UnlockChallengeInfo {
    RandomText { prompt: String },
    Passcode,
    Cooldown { wait_secs: u64, remaining_secs: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserHeartbeatStatus {
    pub browser_exe: String,
    pub root_pid: u32,
    pub connected: bool,
    pub last_pong_age_secs: Option<u64>,
    pub ext_id: Option<String>,
    pub uptime_secs: u64,
    pub verified: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceStatus {
    pub rules_version: u64,
    pub locked: bool,
    pub wall_clock_tampered: bool,
    pub fail_closed_tamper: bool,
    pub blocks: Vec<BlockProfile>,
    pub effective_rule: EffectiveRule,
    pub browser_heartbeats: Vec<BrowserHeartbeatStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AdminResponse {
    Status { status: ServiceStatus },
    Ok { message: String, status: ServiceStatus },
    UnlockChallenge {
        block_id: String,
        challenge: UnlockChallengeInfo,
    },
    Error { message: String },
}

/// Writes a 4-byte little-endian length-prefixed JSON frame.
pub fn write_frame<W: Write, T: Serialize>(writer: &mut W, msg: &T) -> io::Result<()> {
    let payload =
        serde_json::to_vec(msg).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if payload.len() > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame exceeds maximum size",
        ));
    }
    let len = payload.len() as u32;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(&payload)?;
    writer.flush()
}

/// Reads a 4-byte little-endian length-prefixed JSON frame.
pub fn read_frame<R: Read, T: for<'de> Deserialize<'de>>(reader: &mut R) -> io::Result<T> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf)?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid frame length: {len}"),
        ));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf)?;
    serde_json::from_slice(&buf).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn frame_roundtrip() {
        let msg = HbServerMessage::Ping {
            nonce: "0123456789abcdef".into(),
            rules_version: 3,
        };
        let mut buf = Vec::new();
        write_frame(&mut buf, &msg).unwrap();
        let mut cur = Cursor::new(buf);
        let decoded: HbServerMessage = read_frame(&mut cur).unwrap();
        assert_eq!(msg, decoded);
    }
}
