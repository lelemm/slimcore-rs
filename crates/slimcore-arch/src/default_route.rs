//! An opt-in capture policy for hosts that cannot guarantee named routing.
use super::*;

/// A grant is specific to this call and the system default, which may change.
/// The host must drop any open capture streams when the grant is revoked.
#[derive(Default)]
pub struct DefaultRouteBackend {
    pub allow_default_microphone: bool,
    pub allow_default_camera: bool,
}

fn check_capture(device: Option<&str>, granted: bool) -> MediaResult<()> {
    if device.is_some() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "named capture routing cannot be guaranteed",
        )
        .into());
    }
    if !granted {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "default capture route requires consent",
        )
        .into());
    }
    Ok(())
}

impl MediaBackend for DefaultRouteBackend {
    /// Only speaker IDs are selectable. The application can present a
    /// separate system-default choice for each capture permission.
    fn devices(&self) -> MediaResult<Vec<Device>> {
        Ok(PipeWireBackend
            .devices()?
            .into_iter()
            .filter(|d| d.kind == DeviceKind::Speaker)
            .collect())
    }

    fn open_speaker(
        &self,
        device: Option<&str>,
        format: AudioFormat,
    ) -> MediaResult<Box<dyn Speaker>> {
        PipeWireBackend.open_speaker(device, format)
    }

    fn open_microphone(
        &self,
        device: Option<&str>,
        format: AudioFormat,
    ) -> MediaResult<Box<dyn Microphone>> {
        check_capture(device, self.allow_default_microphone)?;
        PipeWireBackend.open_microphone(None, format)
    }

    fn open_camera(
        &self,
        device: Option<&str>,
        format: VideoFormat,
    ) -> MediaResult<Box<dyn Camera>> {
        check_capture(device, self.allow_default_camera)?;
        PipeWireBackend.open_camera(None, format)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Error, ErrorKind};
    fn rejected<T>(result: MediaResult<T>) -> ErrorKind {
        result
            .err()
            .unwrap()
            .downcast_ref::<Error>()
            .unwrap()
            .kind()
    }
    #[test]
    fn reject_before_connecting_to_pipewire() {
        let mut backend = DefaultRouteBackend::default();
        assert_eq!(
            rejected(backend.open_microphone(None, MIC)),
            ErrorKind::PermissionDenied
        );
        backend.allow_default_microphone = true;
        assert_eq!(
            rejected(backend.open_camera(None, CAMERA)),
            ErrorKind::PermissionDenied
        );
        backend.allow_default_camera = true;
        for name in ["", "named"] {
            assert_eq!(
                rejected(backend.open_microphone(Some(name), MIC)),
                ErrorKind::Unsupported
            );
            assert_eq!(
                rejected(backend.open_camera(Some(name), CAMERA)),
                ErrorKind::Unsupported
            );
        }
    }
}
