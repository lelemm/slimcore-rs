use crate::formats;
use jni::{
    JNIEnv, JavaVM,
    objects::{GlobalRef, JObject, JObjectArray, JShortArray, JString, JValue},
};
use slimcore_core::media::*;
use std::{sync::Arc, time::Duration};

/// Retains a global reference to an org.slimcore.media.MediaHost.
pub struct AndroidBackend(Handle);

struct Handle {
    vm: Arc<JavaVM>,
    object: GlobalRef,
}

impl Handle {
    // Bound local references even on permanently attached worker threads.
    fn call<T>(&self, op: impl FnOnce(&mut JNIEnv, &JObject) -> MediaResult<T>) -> MediaResult<T> {
        let mut env = self.vm.attach_current_thread()?;
        env.with_local_frame(32, |env| {
            let result = op(env, self.object.as_obj());
            if env.exception_check()? {
                let exception = env.exception_occurred()?;
                env.exception_clear()?;
                let message = JString::from(
                    env.call_method(exception, "toString", "()Ljava/lang/String;", &[])?
                        .l()?,
                );
                return Err(String::from(env.get_string(&message)?).into());
            }
            result
        })
    }

    fn open(&self, id: &str, name: &str, signature: &str, args: &[i32]) -> MediaResult<Handle> {
        self.call(|env, host| {
            let selector = env.new_string(id)?;
            let mut values = vec![JValue::Object(&selector)];
            values.extend(args.iter().copied().map(JValue::Int));
            let object = env.call_method(host, name, signature, &values)?.l()?;
            Ok(Handle {
                vm: self.vm.clone(),
                object: env.new_global_ref(object)?,
            })
        })
    }
}

impl AndroidBackend {
    /// Pass an instance created by the app. Run media operations off the main thread.
    pub fn new(env: &JNIEnv, host: &JObject) -> MediaResult<Self> {
        if host.is_null() {
            return Err("null MediaHost".into());
        }
        Ok(Self(Handle {
            vm: Arc::new(env.get_java_vm()?),
            object: env.new_global_ref(host)?,
        }))
    }
}

fn selector<'a>(kind: &str, id: Option<&'a str>) -> MediaResult<&'a str> {
    match id {
        None => Ok("default"),
        Some(s) => s
            .strip_prefix(kind)
            .and_then(|s| s.strip_prefix(':'))
            .ok_or_else(|| "invalid device kind".into()),
    }
}

impl MediaBackend for AndroidBackend {
    fn devices(&self) -> MediaResult<Vec<Device>> {
        self.0.call(|env, host| {
            let rows = JObjectArray::from(
                env.call_method(host, "devices", "()[Ljava/lang/String;", &[])?
                    .l()?,
            );
            let mut devices = vec![];
            for i in (0..env.get_array_length(&rows)?).step_by(4) {
                let mut field = |n| -> MediaResult<String> {
                    let item = env.get_object_array_element(&rows, i + n)?;
                    let s = env.auto_local(JString::from(item));
                    Ok(env.get_string(&s)?.into())
                };
                let key = field(0)?;
                let id = field(1)?;
                let kind = match key.as_str() {
                    "mic" => DeviceKind::Microphone,
                    "speaker" => DeviceKind::Speaker,
                    "camera" => DeviceKind::Camera,
                    _ => return Err("invalid Android device".into()),
                };
                let access = match field(2)?.as_str() {
                    "available" => Access::Available,
                    "consent" => Access::RequiresConsent,
                    "denied" => Access::Denied,
                    _ => Access::Unknown,
                };
                let is_default = id == "default"
                    || (kind == DeviceKind::Camera
                        && !devices.iter().any(|d: &Device| d.kind == kind));
                devices.push(Device {
                    id: format!("{key}:{id}"),
                    kind,
                    access,
                    label: field(3)?,
                    is_default,
                });
            }
            Ok(devices)
        })
    }

    fn open_speaker(&self, id: Option<&str>, format: AudioFormat) -> MediaResult<Box<dyn Speaker>> {
        let (rate, ch) = formats::audio(format)?;
        let handle = self.0.open(
            selector("speaker", id)?,
            "speaker",
            "(Ljava/lang/String;II)Lorg/slimcore/media/Playback;",
            &[rate, ch],
        )?;
        Ok(Box::new(Output(Stream(handle, format))))
    }

    fn open_microphone(
        &self,
        id: Option<&str>,
        format: AudioFormat,
    ) -> MediaResult<Box<dyn Microphone>> {
        let (rate, ch) = formats::audio(format)?;
        let handle = self.0.open(
            selector("mic", id)?,
            "microphone",
            "(Ljava/lang/String;II)Lorg/slimcore/media/Capture;",
            &[rate, ch],
        )?;
        Ok(Box::new(Input(Stream(handle, format))))
    }

    fn open_camera(&self, id: Option<&str>, format: VideoFormat) -> MediaResult<Box<dyn Camera>> {
        let (width, height, fps) = formats::video(format)?;
        let handle = self.0.open(
            selector("camera", id)?,
            "camera",
            "(Ljava/lang/String;III)Lorg/slimcore/media/Video;",
            &[width, height, fps],
        )?;
        Ok(Box::new(Stream(handle, format)))
    }
}

struct Stream<F>(Handle, F);
struct Output(Stream<AudioFormat>);
struct Input(Stream<AudioFormat>);

impl<F> Drop for Stream<F> {
    fn drop(&mut self) {
        let _ = self.0.call(|env, stream| {
            env.call_method(stream, "close", "()V", &[])?;
            Ok(())
        });
    }
}

fn millis(duration: Duration) -> JValue<'static, 'static> {
    JValue::Int(duration.as_millis().try_into().unwrap_or(i32::MAX))
}

impl Speaker for Output {
    fn format(&self) -> AudioFormat {
        self.0.1
    }
    fn write(&mut self, samples: &[i16]) -> MediaResult<()> {
        if samples.len() % self.format().channels as usize != 0 {
            return Err("partial PCM frame".into());
        }
        self.0.0.call(|env, stream| {
            let buffer = env.new_short_array(samples.len().try_into()?)?;
            env.set_short_array_region(&buffer, 0, samples)?;
            env.call_method(stream, "write", "([S)V", &[JValue::Object(&buffer)])?;
            Ok(())
        })
    }
}

impl Microphone for Input {
    fn format(&self) -> AudioFormat {
        self.0.1
    }
    fn read(&mut self, timeout: Duration) -> MediaResult<Option<Vec<i16>>> {
        self.0.0.call(|env, stream| {
            let data = JShortArray::from(
                env.call_method(stream, "read", "(I)[S", &[millis(timeout)])?
                    .l()?,
            );
            if data.is_null() {
                return Ok(None);
            }
            let mut out = vec![0; env.get_array_length(&data)? as usize];
            env.get_short_array_region(data, 0, &mut out)?;
            Ok(Some(out))
        })
    }
}

impl Camera for Stream<VideoFormat> {
    fn format(&self) -> VideoFormat {
        self.1
    }
    fn read(&mut self, timeout: Duration) -> MediaResult<Option<VideoFrame>> {
        self.0.call(|env, stream| {
            let data = env
                .call_method(stream, "read", "(I)[B", &[millis(timeout)])?
                .l()?;
            if data.is_null() {
                return Ok(None);
            }
            let nanos = env.call_method(stream, "timestamp", "()J", &[])?.j()?;
            Ok(Some(VideoFrame {
                timestamp: Duration::from_nanos(nanos.try_into()?),
                bytes: env.convert_byte_array(jni::objects::JByteArray::from(data))?,
            }))
        })
    }
}
