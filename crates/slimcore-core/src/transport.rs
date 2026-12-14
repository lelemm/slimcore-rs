//! Transport boundary shared by native and portable endpoints.

/// AVD SlimCore listener registered by MsTeamsPluginAvd.dll at 0x180004120.
pub const CHANNEL_NAME: &str = "com.microsoft.rdc.dvc.cpc.1";

/// A complete message emitted by an endpoint for one open channel.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutboundMessage {
    pub channel_id: u32,
    pub payload: Vec<u8>,
}

/// The endpoint side of the SlimCore DVC. Input payloads are reassembled by IronRDP.
pub trait ChannelEndpoint {
    type Error: std::error::Error;

    fn open(&mut self, channel_id: u32) -> Result<(), Self::Error>;
    fn receive(&mut self, channel_id: u32, payload: &[u8]) -> Result<(), Self::Error>;
    fn poll_outbound(&mut self) -> Result<Option<OutboundMessage>, Self::Error>;
    /// Once outbound writes are drained, return a channel the endpoint closed locally.
    fn poll_close(&mut self) -> Result<Option<u32>, Self::Error> {
        Ok(None)
    }

    fn close(&mut self, channel_id: u32) -> Result<(), Self::Error>;
}
