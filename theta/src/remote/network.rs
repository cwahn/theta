use std::sync::Arc;

use bytes::Bytes;
use futures::{
    FutureExt,
    future::{BoxFuture, Shared},
};
use iroh::{
    Endpoint, EndpointAddr, PublicKey,
    endpoint::{
        ConnectError, ConnectingError, Connection, ConnectionError, ReadExactError, RecvStream,
        SendStream, TransportAddrInfo, VarInt, WriteError,
    },
};
use thiserror::Error;

use crate::compat;

const MAX_FRAME_SIZE: usize = 16 * 1024 * 1024;

pub(crate) trait SendFrameExt {
    async fn send_frame(&mut self, data: Vec<u8>) -> Result<(), NetworkError>;
}

pub(crate) trait RecvFrameExt {
    async fn recv_frame_into(&mut self, buf: &mut Vec<u8>) -> Result<(), NetworkError>;
}

#[derive(Debug, Clone, Error)]
pub enum NetworkError {
    #[error(transparent)]
    ConnectError(#[from] Arc<ConnectError>),
    #[error(transparent)]
    ConnectionError(#[from] Arc<ConnectionError>),
    #[error(transparent)]
    ConnectingError(#[from] Arc<ConnectingError>),
    #[error("peer closed while accepting")]
    PeerClosedWhileAccepting,
    #[error(transparent)]
    IoError(#[from] Arc<std::io::Error>),
    #[error(transparent)]
    ReadExactError(#[from] Arc<ReadExactError>),
    #[error(transparent)]
    WriteError(#[from] Arc<WriteError>),
    #[error("frame too large: {size} bytes (max {max} bytes)")]
    FrameTooLarge { size: usize, max: usize },
}

pub(crate) struct Network {
    pub(crate) endpoint: Endpoint,
}

pub(crate) struct PreparedConn {
    inner: Shared<BoxFuture<'static, Result<PreparedConnInner, NetworkError>>>,
}

#[derive(Debug, Clone)]
struct PreparedConnInner {
    conn: Connection,
}

impl SendFrameExt for SendStream {
    async fn send_frame(&mut self, data: Vec<u8>) -> Result<(), NetworkError> {
        if data.len() > MAX_FRAME_SIZE {
            return Err(NetworkError::FrameTooLarge {
                size: data.len(),
                max: MAX_FRAME_SIZE,
            });
        }

        let Ok(len) = u32::try_from(data.len()) else {
            return Err(NetworkError::FrameTooLarge {
                size: data.len(),
                max: MAX_FRAME_SIZE,
            });
        };

        let header = Bytes::copy_from_slice(&len.to_be_bytes());
        let payload = Bytes::from(data);

        self.write_all_chunks(&mut [header, payload])
            .await
            .map_err(|e| NetworkError::WriteError(Arc::new(e)))?;

        Ok(())
    }
}

impl RecvFrameExt for RecvStream {
    async fn recv_frame_into(&mut self, buf: &mut Vec<u8>) -> Result<(), NetworkError> {
        let mut len_buf = [0u8; 4];

        self.read_exact(&mut len_buf)
            .await
            .map_err(|e| NetworkError::ReadExactError(Arc::new(e)))?;

        let len = u32::from_be_bytes(len_buf) as usize;

        if len > MAX_FRAME_SIZE {
            return Err(NetworkError::FrameTooLarge {
                size: len,
                max: MAX_FRAME_SIZE,
            });
        }

        buf.resize(len, 0);
        self.read_exact(buf)
            .await
            .map_err(|e| NetworkError::ReadExactError(Arc::new(e)))?;

        Ok(())
    }
}

impl Network {
    pub(crate) const fn new(endpoint: Endpoint) -> Self {
        Self { endpoint }
    }

    pub(crate) fn public_key(&self) -> PublicKey {
        self.endpoint.id()
    }

    pub(crate) async fn connect(&self, addr: EndpointAddr) -> Result<Connection, NetworkError> {
        let conn = self
            .endpoint
            .connect(addr, b"theta")
            .await
            .map_err(|e| NetworkError::ConnectError(Arc::new(e)))?;

        Ok(conn)
    }

    pub(crate) async fn accept(&self) -> Result<(PublicKey, Connection), NetworkError> {
        let Some(incoming) = self.endpoint.accept().await else {
            return Err(NetworkError::PeerClosedWhileAccepting);
        };

        let pending = incoming
            .accept()
            .map_err(|e| NetworkError::ConnectionError(Arc::new(e)))?;

        let conn = match pending.await {
            Err(err) => return Err(NetworkError::ConnectingError(Arc::new(err))),
            Ok(conn) => conn,
        };

        let pubkey = conn.remote_id();

        Ok((pubkey, conn))
    }

    pub(crate) fn connect_and_prepare(&self, pubkey: PublicKey) -> PreparedConn {
        let this = self.clone();
        let fut = async move {
            let addr = match this
                .endpoint
                .remote_info(pubkey)
                .await
                .filter(|i| i.addrs().next().is_some())
            {
                Some(info) => {
                    let key = info.id();

                    EndpointAddr::from_parts(
                        key,
                        info.into_addrs().map(TransportAddrInfo::into_addr),
                    )
                }
                None => Self::addr_with_relay_fallback(&this.endpoint, pubkey).await,
            };

            let conn = this.connect(addr).await?;

            Ok(PreparedConnInner { conn })
        };

        PreparedConn {
            inner: fut.boxed().shared(),
        }
    }

    pub(crate) async fn accept_and_prepare(
        &self,
    ) -> Result<(PublicKey, PreparedConn), NetworkError> {
        let (pubkey, conn) = self.accept().await?;
        let fut = async move { Ok(PreparedConnInner { conn }) };

        Ok((
            pubkey,
            PreparedConn {
                inner: fut.boxed().shared(),
            },
        ))
    }

    async fn addr_with_relay_fallback(endpoint: &Endpoint, pubkey: PublicKey) -> EndpointAddr {
        if compat::timeout(std::time::Duration::from_secs(5), endpoint.online())
            .await
            .is_err()
        {
            tracing::warn!("relay not ready within 5 s, connecting without relay hint");

            return EndpointAddr::from(pubkey);
        }

        let mut addrs = endpoint.addr().addrs;

        addrs.retain(iroh::TransportAddr::is_relay);

        if addrs.is_empty() {
            EndpointAddr::from(pubkey)
        } else {
            EndpointAddr::from_parts(pubkey, addrs)
        }
    }
}

impl PreparedConn {
    pub(crate) async fn open_bi(&self) -> Result<(SendStream, RecvStream), NetworkError> {
        let inner = self.get().await?;

        inner
            .conn
            .open_bi()
            .await
            .map_err(|e| NetworkError::ConnectionError(Arc::new(e)))
    }

    pub(crate) async fn accept_bi(&self) -> Result<(SendStream, RecvStream), NetworkError> {
        let inner = self.get().await?;

        inner
            .conn
            .accept_bi()
            .await
            .map_err(|e| NetworkError::ConnectionError(Arc::new(e)))
    }

    pub(crate) fn close(&self, reason: &'static [u8]) {
        let inner = self.inner.clone();

        compat::spawn(async move {
            if let Ok(inner) = inner.await {
                inner.conn.close(VarInt::from_u32(0), reason);
            }
        });
    }

    async fn get(&self) -> Result<PreparedConnInner, NetworkError> {
        self.inner.clone().await
    }
}

impl Clone for Network {
    fn clone(&self) -> Self {
        Self {
            endpoint: self.endpoint.clone(),
        }
    }
}

impl std::fmt::Debug for Network {
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fmt.debug_struct("Network")
            .field("endpoint", &self.endpoint)
            .finish()
    }
}

impl Clone for PreparedConn {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl std::fmt::Debug for PreparedConn {
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fmt.debug_struct("PreparedConn").finish()
    }
}
