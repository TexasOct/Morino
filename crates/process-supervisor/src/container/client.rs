//! Typed async client for the frozen `supervisor.v2` container protocol.
use std::{
    fmt::{Display, Formatter},
    io,
    path::{Path, PathBuf},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    net::{
        UnixStream,
        unix::{OwnedReadHalf, OwnedWriteHalf},
    },
};

use super::protocol::{
    ClientFrame, Mode, ProcSummary, Request, Response, ServerFrame, WorkerStatus,
};

#[derive(Clone, Debug)]
pub struct ClientError {
    pub code: String,
    pub detail: String,
}

impl Display for ClientError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.detail)
    }
}

impl std::error::Error for ClientError {}

impl From<io::Error> for ClientError {
    fn from(err: io::Error) -> Self {
        Self {
            code: "io".to_owned(),
            detail: err.to_string(),
        }
    }
}

#[derive(Clone)]
pub struct ContainerClient {
    socket_path: PathBuf,
}

impl ContainerClient {
    pub fn connect(socket_path: impl AsRef<Path>) -> Self {
        Self {
            socket_path: socket_path.as_ref().to_path_buf(),
        }
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    async fn call<T: DeserializeOwned>(&self, req: &Request) -> Result<T, ClientError> {
        let stream = UnixStream::connect(&self.socket_path).await?;
        let (r, mut w) = stream.into_split();
        let mut line = serde_json::to_vec(req).map_err(|e| ClientError {
            code: "encode".to_owned(),
            detail: e.to_string(),
        })?;
        line.push(b'\n');
        w.write_all(&line).await?;
        w.flush().await?;

        let mut reader = BufReader::new(r);
        let mut resp_line = String::new();
        let n = reader.read_line(&mut resp_line).await?;
        if n == 0 {
            return Err(ClientError {
                code: "eof".to_owned(),
                detail: "supervisor closed connection".to_owned(),
            });
        }
        let resp: Response = serde_json::from_str(&resp_line).map_err(|e| ClientError {
            code: "decode".to_owned(),
            detail: e.to_string(),
        })?;
        match resp {
            Response::Ok { result } => serde_json::from_value(result).map_err(|e| ClientError {
                code: "decode".to_owned(),
                detail: e.to_string(),
            }),
            Response::Err { code, detail } => Err(ClientError { code, detail }),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn proc_spawn(
        &self,
        id: impl Into<String>,
        label: impl Into<String>,
        mode: Mode,
        argv: Vec<String>,
        cwd: impl Into<String>,
        env: Vec<(String, String)>,
        meta: &[u8],
    ) -> Result<ProcSummary, ClientError> {
        self.call(&Request::ProcSpawn {
            id: id.into(),
            label: label.into(),
            mode,
            argv,
            cwd: cwd.into(),
            env,
            meta_b64: STANDARD.encode(meta),
        })
        .await
    }

    pub async fn proc_list(&self) -> Result<Vec<ProcSummary>, ClientError> {
        self.call(&Request::ProcList).await
    }

    pub async fn proc_checkpoint(
        &self,
        id: impl Into<String>,
        ack_cursor: u64,
        meta: &[u8],
    ) -> Result<ProcSummary, ClientError> {
        self.call(&Request::ProcCheckpoint {
            id: id.into(),
            ack_cursor,
            meta_b64: STANDARD.encode(meta),
        })
        .await
    }

    pub async fn proc_close(
        &self,
        id: impl Into<String>,
        graceful_ms: u64,
    ) -> Result<Option<i32>, ClientError> {
        let val: Value = self
            .call(&Request::ProcClose {
                id: id.into(),
                graceful_ms,
            })
            .await?;
        Ok(val
            .get("exit_code")
            .and_then(|v| v.as_i64())
            .map(|v| v as i32))
    }

    pub async fn worker_restart(&self, planned: bool) -> Result<WorkerStatus, ClientError> {
        self.call(&Request::WorkerRestart { planned }).await
    }

    pub async fn worker_observe(&self) -> Result<WorkerStatus, ClientError> {
        self.call(&Request::WorkerObserve).await
    }

    pub async fn shutdown_all(&self) -> Result<(), ClientError> {
        let _: Value = self.call(&Request::ShutdownAll).await?;
        Ok(())
    }

    pub async fn proc_attach(
        &self,
        id: impl Into<String>,
        from_cursor: u64,
    ) -> Result<(ProcSummary, AttachedStream), ClientError> {
        let stream = UnixStream::connect(&self.socket_path).await?;
        let (r, mut w) = stream.into_split();
        let req = Request::ProcAttach {
            id: id.into(),
            from_cursor,
        };
        let mut line = serde_json::to_vec(&req).map_err(|e| ClientError {
            code: "encode".to_owned(),
            detail: e.to_string(),
        })?;
        line.push(b'\n');
        w.write_all(&line).await?;
        w.flush().await?;

        let mut reader = BufReader::new(r);
        let mut resp_line = String::new();
        let n = reader.read_line(&mut resp_line).await?;
        if n == 0 {
            return Err(ClientError {
                code: "eof".to_owned(),
                detail: "supervisor closed attach handshake".to_owned(),
            });
        }
        let resp: Response = serde_json::from_str(&resp_line).map_err(|e| ClientError {
            code: "decode".to_owned(),
            detail: e.to_string(),
        })?;
        let summary: ProcSummary = match resp {
            Response::Ok { result } => serde_json::from_value(result).map_err(|e| ClientError {
                code: "decode".to_owned(),
                detail: e.to_string(),
            })?,
            Response::Err { code, detail } => return Err(ClientError { code, detail }),
        };
        Ok((
            summary,
            AttachedStream {
                lines: reader.lines(),
                writer: w,
            },
        ))
    }
}

pub struct AttachedStream {
    lines: Lines<BufReader<OwnedReadHalf>>,
    writer: OwnedWriteHalf,
}

pub enum AttachedEvent {
    Stdout {
        first: u64,
        next: u64,
        gap: bool,
        data: Vec<u8>,
    },
    Stderr(Vec<u8>),
    Exited(Option<i32>),
}

impl AttachedStream {
    pub fn split(self) -> (AttachedReader, AttachedWriter) {
        (
            AttachedReader { lines: self.lines },
            AttachedWriter {
                writer: self.writer,
            },
        )
    }

    pub async fn recv(&mut self) -> Result<Option<AttachedEvent>, ClientError> {
        recv_frame(&mut self.lines).await
    }

    async fn send(&mut self, frame: &ClientFrame) -> Result<(), ClientError> {
        send_frame(&mut self.writer, frame).await
    }

    pub async fn write(&mut self, data: &[u8]) -> Result<(), ClientError> {
        self.send(&ClientFrame::Write {
            data_b64: STANDARD.encode(data),
        })
        .await
    }

    pub async fn resize(
        &mut self,
        rows: u16,
        cols: u16,
        pixel_width: u16,
        pixel_height: u16,
    ) -> Result<(), ClientError> {
        self.send(&ClientFrame::Resize {
            rows,
            cols,
            pixel_width,
            pixel_height,
        })
        .await
    }

    pub async fn ack(&mut self, cursor: u64) -> Result<(), ClientError> {
        self.send(&ClientFrame::Ack { cursor }).await
    }

    pub async fn signal(&mut self, sig: i32) -> Result<(), ClientError> {
        self.send(&ClientFrame::Signal { sig }).await
    }

    pub async fn detach(mut self) -> Result<(), ClientError> {
        self.send(&ClientFrame::Detach).await
    }
}

pub struct AttachedReader {
    lines: Lines<BufReader<OwnedReadHalf>>,
}

impl AttachedReader {
    #[cfg(test)]
    pub(super) fn from_read_half(read_half: OwnedReadHalf) -> Self {
        Self {
            lines: BufReader::new(read_half).lines(),
        }
    }

    pub async fn recv(&mut self) -> Result<Option<AttachedEvent>, ClientError> {
        recv_frame(&mut self.lines).await
    }
}

pub struct AttachedWriter {
    writer: OwnedWriteHalf,
}

impl AttachedWriter {
    pub async fn write(&mut self, data: &[u8]) -> Result<(), ClientError> {
        send_frame(
            &mut self.writer,
            &ClientFrame::Write {
                data_b64: STANDARD.encode(data),
            },
        )
        .await
    }

    pub async fn ack(&mut self, cursor: u64) -> Result<(), ClientError> {
        send_frame(&mut self.writer, &ClientFrame::Ack { cursor }).await
    }

    pub async fn detach(mut self) -> Result<(), ClientError> {
        send_frame(&mut self.writer, &ClientFrame::Detach).await
    }
}

async fn recv_frame(
    lines: &mut Lines<BufReader<OwnedReadHalf>>,
) -> Result<Option<AttachedEvent>, ClientError> {
    let Some(line) = lines.next_line().await? else {
        return Ok(None);
    };
    let frame: ServerFrame = serde_json::from_str(&line).map_err(|e| ClientError {
        code: "decode".to_owned(),
        detail: e.to_string(),
    })?;
    match frame {
        ServerFrame::Stdout {
            first,
            next,
            gap,
            data_b64,
        } => Ok(Some(AttachedEvent::Stdout {
            first,
            next,
            gap,
            data: STANDARD
                .decode(data_b64.as_bytes())
                .map_err(|e| ClientError {
                    code: "decode".to_owned(),
                    detail: e.to_string(),
                })?,
        })),
        ServerFrame::Stderr { data_b64 } => Ok(Some(AttachedEvent::Stderr(
            STANDARD
                .decode(data_b64.as_bytes())
                .map_err(|e| ClientError {
                    code: "decode".to_owned(),
                    detail: e.to_string(),
                })?,
        ))),
        ServerFrame::Exited { code } => Ok(Some(AttachedEvent::Exited(code))),
    }
}

async fn send_frame(writer: &mut OwnedWriteHalf, frame: &ClientFrame) -> Result<(), ClientError> {
    let mut line = serde_json::to_vec(frame).map_err(|e| ClientError {
        code: "encode".to_owned(),
        detail: e.to_string(),
    })?;
    line.push(b'\n');
    writer.write_all(&line).await?;
    writer.flush().await?;
    Ok(())
}
