pub mod provider;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use uuid::Uuid;

macro_rules! ids {
    ($($name:ident),+) => {$(
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub Uuid);
        impl $name {
            pub fn new() -> Self { Self(Uuid::new_v4()) }
        }
        impl Default for $name {
            fn default() -> Self { Self::new() }
        }
    )+};
}
ids!(
    ProjectId,
    WorktreeId,
    OperationId,
    TaskId,
    ExecutionId,
    NodeId
);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeState {
    Planned,
    Creating,
    Ready,
    Removing,
    Removed,
    NeedsAttention,
}

impl WorktreeState {
    pub fn allows(self, next: Self) -> bool {
        use WorktreeState::*;
        matches!(
            (self, next),
            (Planned, Creating)
                | (Creating, Ready | NeedsAttention)
                | (Ready, Removing | NeedsAttention)
                | (Removing, Removed | Ready | NeedsAttention)
        )
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub checkout_label: String,
    pub checkout_path: Option<PathBuf>,
    pub base_ref: String,
    pub state: String,
    pub revision: i64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Worktree {
    pub id: WorktreeId,
    pub project_id: ProjectId,
    pub path_label: String,
    pub branch_ref: String,
    pub base_oid: String,
    pub state: WorktreeState,
    pub revision: i64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Request {
    pub jsonrpc: String,
    pub id: String,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Value,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Response {
    pub jsonrpc: String,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

pub const MAX_FRAME: usize = 1024 * 1024;

pub fn read_frame(reader: &mut impl BufRead) -> io::Result<Vec<u8>> {
    let mut frame = Vec::new();
    loop {
        let buf = reader.fill_buf()?;
        let end = buf.iter().position(|&byte| byte == b'\n');
        let count = end.map_or(buf.len(), |index| index + 1);
        if count == 0 || frame.len() + count > MAX_FRAME {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "missing or oversized RPC frame",
            ));
        }
        frame.extend_from_slice(&buf[..count]);
        reader.consume(count);
        if end.is_some() {
            return Ok(frame);
        }
    }
}

pub fn write_frame(writer: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    if bytes.len() > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "oversized RPC frame",
        ));
    }
    writer.write_all(&bytes)?;
    writer.flush()
}

pub fn data_dir() -> io::Result<PathBuf> {
    if let Some(path) = std::env::var_os("WMCTERMD_DATA_DIR") {
        let path = PathBuf::from(path);
        if path.is_absolute() {
            return Ok(path);
        }
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "WMCTERMD_DATA_DIR must be absolute",
        ));
    }
    directories::ProjectDirs::from("dev", "wmcterm", "wmcterm")
        .map(|dirs| dirs.data_local_dir().join("orchestration"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "missing local data directory"))
}

#[cfg(target_os = "linux")]
pub fn call(method: &str, params: Value) -> Result<Value, String> {
    use std::io::BufReader;
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    let request = |id: &str, method: &str, params| Request {
        jsonrpc: "2.0".into(),
        id: id.into(),
        method: method.into(),
        params,
    };
    let connect = || -> io::Result<Value> {
        let mut socket = UnixStream::connect(data_dir()?.join("daemon.sock"))?;
        socket.set_read_timeout(Some(Duration::from_secs(30)))?;
        socket.set_write_timeout(Some(Duration::from_secs(5)))?;
        let mut reader = BufReader::new(socket.try_clone()?);
        for req in [
            request(
                "hello",
                "service.hello",
                serde_json::json!({
                    "protocol": {"major": 1, "minor": 0}, "client": {"namespace": "wmcterm"}
                }),
            ),
            request("call", method, params),
        ] {
            write_frame(&mut socket, &req)?;
            let response: Response = serde_json::from_slice(&read_frame(&mut reader)?)?;
            if response.id != req.id || response.jsonrpc != "2.0" {
                return Err(io::Error::other("invalid daemon response"));
            }
            if let Some(error) = response.error {
                return Err(io::Error::other(format!(
                    "{} ({}): {}",
                    error.message, error.code, error.data
                )));
            }
            if req.id == "call" {
                return response
                    .result
                    .ok_or_else(|| io::Error::other("missing daemon response"));
            }
        }
        unreachable!()
    };
    connect().map_err(|error| error.to_string())
}

#[cfg(not(target_os = "linux"))]
pub fn call(_method: &str, _params: Value) -> Result<Value, String> {
    Err("wmctermd P1 is available on Linux".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transitions_and_frame_bounds() {
        assert!(WorktreeState::Creating.allows(WorktreeState::NeedsAttention));
        assert!(!WorktreeState::Removed.allows(WorktreeState::Ready));
        assert!(read_frame(&mut &vec![b'x'; MAX_FRAME][..]).is_err());
        assert_eq!(read_frame(&mut &b"{}\n"[..]).unwrap(), b"{}\n");
    }
}

pub mod workflow;
