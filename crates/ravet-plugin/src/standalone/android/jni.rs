//! The native methods of the Java shell's `ravet.standalone.RavetNative`
//! class, called through the functions [`export_android!`](crate::export_android)
//! exports from the product's library.
//!
//! The shell calls every method on its main (UI) thread; the runner lives in
//! that thread's local storage, so a call from any other thread finds no
//! runner and does nothing. Panics are caught at this boundary.
use super::{AndroidMidiReceiver, AndroidRunner, AnyRunner, MidiConnection};
use crate::{PluginExport, standalone::StandaloneKernel};
pub use jni;
use jni::{
    JNIEnv,
    objects::{JObject, JString},
    sys::{JNI_FALSE, JNI_TRUE, jboolean, jbyteArray, jint, jstring},
};
use ravet_midi_device::{AMidiInput, AndroidReceiver, AndroidTransport};
use std::{
    cell::RefCell,
    ffi::{CString, c_char, c_int},
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::{
        Once,
        atomic::{AtomicBool, Ordering},
    },
};

thread_local! {
    static RUNNER: RefCell<Option<Box<dyn AnyRunner>>> = const { RefCell::new(None) };
}

/// Packets each byte-stream input holds between audio callbacks.
const MIDI_CAPACITY: usize = 256;

#[link(name = "log")]
unsafe extern "C" {
    fn __android_log_write(priority: c_int, tag: *const c_char, text: *const c_char) -> c_int;
}

/// Write an error line to logcat under the `RAVET` tag (stderr is discarded
/// on Android).
pub fn log_error(text: &str) {
    const ERROR: c_int = 6;
    if let Ok(text) = CString::new(text.replace('\0', " ")) {
        // SAFETY: both pointers are valid NUL-terminated strings for the call.
        unsafe { __android_log_write(ERROR, c"RAVET".as_ptr(), text.as_ptr()) };
    }
}

static PANIC_HOOK: Once = Once::new();
static CONTEXT: Once = Once::new();
static CONTEXT_READY: AtomicBool = AtomicBool::new(false);

/// Log panics to logcat, then run the previous hook. Once per process.
fn install_panic_hook() {
    PANIC_HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            log_error(&format!("panic: {info}"));
            previous(info);
        }));
    });
}

/// Register the Java VM and the application context with `ndk-context`, which
/// cpal's AAudio host reads after opening a stream. Once per process; the
/// context's global reference is kept for the life of the process.
fn initialize_context(env: &mut JNIEnv<'_>, context: &JObject<'_>) -> bool {
    if context.is_null() {
        return CONTEXT_READY.load(Ordering::Acquire);
    }
    CONTEXT.call_once(|| {
        let (Ok(vm), Ok(global)) = (env.get_java_vm(), env.new_global_ref(context)) else {
            return;
        };
        let object = global.as_obj().as_raw();
        // The context outlives every stream: keep the reference forever.
        std::mem::forget(global);
        // SAFETY: runs once per process (`Once`) on the shell's main thread,
        // before any stream (and so any reader) exists; the VM pointer and the
        // leaked global reference stay valid for the life of the process.
        unsafe {
            ndk_context::initialize_android_context(vm.get_java_vm_pointer().cast(), object.cast());
        }
        CONTEXT_READY.store(true, Ordering::Release);
    });
    CONTEXT_READY.load(Ordering::Acquire)
}

fn with<R>(default: R, f: impl FnOnce(&mut dyn AnyRunner) -> R) -> R {
    catch_unwind(AssertUnwindSafe(|| {
        RUNNER.with_borrow_mut(|runner| runner.as_mut().map(|runner| f(runner.as_mut())))
    }))
    .ok()
    .flatten()
    .unwrap_or(default)
}

fn string(env: &mut JNIEnv<'_>, value: &JString<'_>) -> Option<String> {
    if value.is_null() {
        return None;
    }
    env.get_string(value).ok().map(Into::into)
}

fn java_string(env: &mut JNIEnv<'_>, value: Option<&str>) -> jstring {
    value
        .and_then(|value| env.new_string(value).ok())
        .map_or(std::ptr::null_mut(), JString::into_raw)
}

impl MidiConnection for AMidiInput {
    fn reads(&self) -> u64 {
        self.statistics().reads
    }
}

/// `boolean create(Context context, String filesDir)`: a runner for `P`,
/// keeping its state in `<filesDir>/state.ravet`. `context` (the application
/// context) is registered for cpal's AAudio host on the first call. Replaces
/// an earlier runner (which stops and saves).
pub fn create<P: PluginExport, K: StandaloneKernel<P::Processor>>(
    env: &mut JNIEnv<'_>,
    context: &JObject<'_>,
    files_dir: &JString<'_>,
) -> jboolean {
    install_panic_hook();
    if !initialize_context(env, context) {
        log_error("could not register the application context");
        return JNI_FALSE;
    }
    let state = string(env, files_dir).map(|dir| PathBuf::from(dir).join("state.ravet"));
    let created = catch_unwind(AssertUnwindSafe(|| {
        let runner = match AndroidRunner::<P, K>::new(state) {
            Ok(runner) => runner,
            Err(error) => {
                log_error(&format!("could not create the runner: {error}"));
                return None;
            }
        };
        let previous = RUNNER.replace(Some(Box::new(runner)));
        drop(previous);
        Some(())
    }));
    if matches!(created, Ok(Some(()))) {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

/// `String page()`: the editor page, or null without a runner.
pub fn page(env: &mut JNIEnv<'_>) -> jstring {
    let page = with(None, |runner| Some(runner.page().to_owned()));
    java_string(env, page.as_deref())
}

/// `byte[] asset(String path)`: an editor asset, or null.
pub fn asset(env: &mut JNIEnv<'_>, path: &JString<'_>) -> jbyteArray {
    let Some(path) = string(env, path) else {
        return std::ptr::null_mut();
    };
    let Some((data, _)) = with(None, |runner| runner.asset(&path)) else {
        return std::ptr::null_mut();
    };
    env.byte_array_from_slice(data)
        .map_or(std::ptr::null_mut(), |array| array.into_raw())
}

/// `String assetMime(String path)`: an editor asset's content type, or null.
pub fn asset_mime(env: &mut JNIEnv<'_>, path: &JString<'_>) -> jstring {
    let Some(path) = string(env, path) else {
        return std::ptr::null_mut();
    };
    let mime = with(None, |runner| runner.asset(&path).map(|(_, mime)| mime));
    java_string(env, mime)
}

/// `void message(String json)`: a message from the editor page.
pub fn message(env: &mut JNIEnv<'_>, json: &JString<'_>) {
    if let Some(json) = string(env, json) {
        with((), |runner| runner.message(&json));
    }
}

/// `String snapshot()`: the next message for the editor page, or null.
pub fn snapshot(env: &mut JNIEnv<'_>) -> jstring {
    let message = with(None, |runner| runner.snapshot());
    java_string(env, message.as_deref())
}

/// `String start(int sampleRate, int frames)`: start audio; null on success,
/// otherwise the error.
pub fn start(env: &mut JNIEnv<'_>, sample_rate: jint, frames: jint) -> jstring {
    let (Ok(rate), Ok(frames)) = (u32::try_from(sample_rate), u32::try_from(frames)) else {
        return java_string(env, Some("invalid audio settings"));
    };
    let error = with(Some("the runner is not created".to_owned()), |runner| {
        runner
            .start_audio(rate, frames)
            .err()
            .map(|e| e.to_string())
    });
    java_string(env, error.as_deref())
}

/// `void stop()`: stop audio and close every MIDI input.
pub fn stop(_: &mut JNIEnv<'_>) {
    with((), |runner| runner.stop_audio());
}

/// `int addMidi(MidiDevice device, int port, int protocol, String name)`:
/// read output port `port` of an open `MidiDevice` whose
/// `MidiDeviceInfo.getDefaultProtocol()` is `protocol` (-1 for byte-stream
/// devices). Returns the input's key, or -1. The Java device must stay open
/// until `removeMidi(key)` or `stop()` returns.
pub fn add_midi(
    env: &mut JNIEnv<'_>,
    device: &JObject<'_>,
    port: jint,
    protocol: jint,
    name: &JString<'_>,
) -> jint {
    let name = string(env, name).unwrap_or_else(|| "MIDI device".into());
    let Some(transport) = AndroidTransport::from_default_protocol(protocol) else {
        return -1;
    };
    if device.is_null() {
        return -1;
    }
    let capacity = match transport {
        AndroidTransport::ByteStream => MIDI_CAPACITY,
        AndroidTransport::Ump(_) => crate::standalone::UMP_CAPACITY,
    };
    // SAFETY: `env` is this thread's JNIEnv for the duration of this native
    // call, and `device` a live reference the shell keeps open until the input
    // is removed (the documented contract of this method).
    let opened = unsafe {
        AMidiInput::open(
            env.get_raw().cast(),
            device.as_raw().cast(),
            port,
            transport,
            capacity,
        )
    };
    let Ok((input, receiver)) = opened else {
        return -1;
    };
    let receiver = match receiver {
        AndroidReceiver::Midi(receiver) => AndroidMidiReceiver::Midi(receiver),
        AndroidReceiver::Ump(receiver) => AndroidMidiReceiver::Ump(receiver),
    };
    // On failure the closure (and the input) is dropped here, on this thread.
    let mut input = Some(Box::new(input) as Box<dyn MidiConnection>);
    let key = with(None, |runner| {
        let input = input.take()?;
        runner.add_midi_input(&name, receiver, input).ok()
    });
    drop(input);
    key.and_then(|key| jint::try_from(key).ok()).unwrap_or(-1)
}

/// `void removeMidi(int key)`: close a MIDI input added by `addMidi`.
pub fn remove_midi(_: &mut JNIEnv<'_>, key: jint) {
    if let Ok(key) = u32::try_from(key) {
        with((), |runner| runner.remove_midi_input(key));
    }
}

/// `String status()`: one status line, or null without a runner.
pub fn status(env: &mut JNIEnv<'_>) -> jstring {
    let status = with(None, |runner| Some(runner.status()));
    java_string(env, status.as_deref())
}

/// `String save()`: save the instance's state; null on success, otherwise
/// the error.
pub fn save(env: &mut JNIEnv<'_>) -> jstring {
    let error = with(None, |runner| runner.save().err().map(|e| e.to_string()));
    java_string(env, error.as_deref())
}

/// `void destroy()`: stop, save and drop the runner.
pub fn destroy(_: &mut JNIEnv<'_>) {
    let _ = catch_unwind(|| drop(RUNNER.take()));
}
