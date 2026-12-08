//! デーモンとクライアント間のプロトコル。
//! フレーム = [種別 1byte][長さ u32 BE][本体]。制御は JSON、端末データは生バイト。
use serde::{Deserialize, Serialize};
use std::io::{Read, Result, Write, Error, ErrorKind};

pub const T_REQ: u8 = 1; // クライアント→デーモン: JSON 要求
pub const T_RESP: u8 = 2; // デーモン→クライアント: JSON 応答
pub const T_OUT: u8 = 3; // デーモン→クライアント: 端末出力
pub const T_IN: u8 = 4; // クライアント→デーモン: キー入力
pub const T_RESIZE: u8 = 5; // クライアント→デーモン: cols(u16 BE) rows(u16 BE)
pub const T_EXIT: u8 = 6; // デーモン→クライアント: プロセス終了

const MAX_FRAME: usize = 16 * 1024 * 1024;

pub fn write_frame(w: &mut impl Write, t: u8, data: &[u8]) -> Result<()> {
    let mut h = [0u8; 5];
    h[0] = t;
    h[1..].copy_from_slice(&(data.len() as u32).to_be_bytes());
    w.write_all(&h)?;
    w.write_all(data)?;
    w.flush()
}

pub fn read_frame(r: &mut impl Read) -> Result<(u8, Vec<u8>)> {
    let mut h = [0u8; 5];
    r.read_exact(&mut h)?;
    let len = u32::from_be_bytes([h[1], h[2], h[3], h[4]]) as usize;
    if len > MAX_FRAME {
        return Err(Error::new(ErrorKind::InvalidData, "frame too large"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok((h[0], buf))
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct SessionInfo {
    pub id: String,
    pub name: String,
    pub cwd: String,
    pub created: u64,
    pub alive: bool,
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Req {
    New { cwd: Option<String>, cmd: Option<String>, name: Option<String>, cols: u16, rows: u16 },
    List,
    Attach { id: String, cols: u16, rows: u16 },
    Kill { id: String },
    Rename { id: String, name: String },
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "res", rename_all = "snake_case")]
pub enum Resp {
    Ok,
    Err { msg: String },
    Created { id: String },
    List { sessions: Vec<SessionInfo> },
    Attached { alive: bool },
}
