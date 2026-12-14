use slimcore_core::{
    identity::Identity,
    machine::{Runtime, Work},
    protocol::{Capabilities, EngineInfo},
};
use std::{io, sync::mpsc, task::Poll};
pub struct LocalEngine {
    pub control: mpsc::Sender<Work>,
}

impl Identity for LocalEngine {
    fn instance(&self) -> Option<&str> {
        Some("offline")
    }
    fn version(&self, name: &str) -> Option<f64> {
        (name == "fixture").then_some(1.0)
    }
    fn has_method(&self, _: &str) -> Option<bool> {
        None
    }
}

impl Runtime for LocalEngine {
    fn poll_start(&mut self) -> Poll<io::Result<EngineInfo>> {
        Poll::Ready(Ok(EngineInfo {
            platform: "fixture".into(),
            vdi_vendor: 0,
            rd_client_version: String::new(),
            rd_client_product_name: String::new(),
            rd_client_process_name: String::new(),
            rd_client_sandboxed: false,
            client_os_version: String::new(),
            node_id: None,
            version: "local".into(),
            caps: Capabilities {
                screen_share_fallback: true,
                content_protection: false,
                content_protection_events: false,
            },
            plugin_version: String::new(),
            sc_platform: "fixture".into(),
            is_seamless: false,
        }))
    }

    fn connection_status(&self) -> bool {
        true
    }

    fn submit(&mut self, work: Vec<Work>) -> io::Result<()> {
        for item in work {
            self.control.send(item).unwrap();
        }
        Ok(())
    }
}
