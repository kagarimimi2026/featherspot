//! Experimental Android `cdylib` entry point for `featherspot`.

#[cfg(target_os = "android")]
mod android_ctx {
    use std::ffi::{CString, c_void};
    use std::sync::{Once, OnceLock};
    use std::time::Duration;

    use featherplay_platform::media_controls::{self, MediaEvent, MediaState};

    static INIT: Once = Once::new();

    struct MediaJni {
        vm: *mut jni_sys::JavaVM,
        cls: jni_sys::jclass,
        update_mid: jni_sys::jmethodID,
        release_mid: jni_sys::jmethodID,
    }

    // SAFETY: `JavaVM*`, global `jclass`, and static `jmethodID`s are process-wide JNI handles
    // valid across all threads attached to the JVM.
    unsafe impl Send for MediaJni {}
    unsafe impl Sync for MediaJni {}

    static MEDIA_JNI: OnceLock<MediaJni> = OnceLock::new();

    unsafe fn with_env<F: FnOnce(*mut jni_sys::JNIEnv)>(vm: *mut jni_sys::JavaVM, f: F) {
        let mut env: *mut c_void = std::ptr::null_mut();
        // SAFETY: `vm` is a valid process-wide `JavaVM*`.
        let status = unsafe { ((**vm).v1_2.GetEnv)(vm, &mut env, jni_sys::JNI_VERSION_1_6) };
        let mut attached = false;
        if status == jni_sys::JNI_EDETACHED {
            // SAFETY: attaches the current thread to the JVM cleanly.
            if unsafe { ((**vm).v1_1.AttachCurrentThread)(vm, &mut env, std::ptr::null_mut()) }
                != jni_sys::JNI_OK
            {
                return;
            }
            attached = true;
        } else if status != jni_sys::JNI_OK {
            return;
        }
        if !env.is_null() {
            f(env.cast::<jni_sys::JNIEnv>());
        }
        if attached {
            // SAFETY: balances `AttachCurrentThread` on this thread.
            unsafe {
                ((**vm).v1_1.DetachCurrentThread)(vm);
            }
        }
    }

    fn update_media(state: &MediaState) {
        let Some(jni) = MEDIA_JNI.get() else {
            return;
        };
        let title = CString::new(state.title.replace('\0', "")).unwrap_or_default();
        let artist = CString::new(state.artist.replace('\0', "")).unwrap_or_default();
        let album = CString::new(state.album.as_deref().unwrap_or("").replace('\0', ""))
            .unwrap_or_default();
        let art_url = CString::new(state.art_url.as_deref().unwrap_or("").replace('\0', ""))
            .unwrap_or_default();
        let duration_ms = state
            .duration
            .map(|d| d.as_millis().min(i64::MAX as u128) as i64)
            .unwrap_or(0);
        let position_ms = state.position.as_millis().min(i64::MAX as u128) as i64;
        let playing = if state.playing {
            jni_sys::JNI_TRUE
        } else {
            jni_sys::JNI_FALSE
        };
        let speed = state.speed;

        // SAFETY: `jni.vm`, `jni.cls`, and `jni.update_mid` are valid global JNI handles.
        unsafe {
            with_env(jni.vm, |env| {
                let jtitle = ((**env).v1_1.NewStringUTF)(env, title.as_ptr());
                let jartist = ((**env).v1_1.NewStringUTF)(env, artist.as_ptr());
                let jalbum = ((**env).v1_1.NewStringUTF)(env, album.as_ptr());
                let jart = ((**env).v1_1.NewStringUTF)(env, art_url.as_ptr());
                let args = [
                    jni_sys::jvalue { l: jtitle },
                    jni_sys::jvalue { l: jartist },
                    jni_sys::jvalue { l: jalbum },
                    jni_sys::jvalue { l: jart },
                    jni_sys::jvalue { j: duration_ms },
                    jni_sys::jvalue { j: position_ms },
                    jni_sys::jvalue { z: playing },
                    jni_sys::jvalue { f: speed },
                ];
                ((**env).v1_1.CallStaticVoidMethodA)(env, jni.cls, jni.update_mid, args.as_ptr());
                if ((**env).v1_2.ExceptionCheck)(env) == jni_sys::JNI_TRUE {
                    ((**env).v1_1.ExceptionClear)(env);
                }
                if !jtitle.is_null() {
                    ((**env).v1_1.DeleteLocalRef)(env, jtitle);
                }
                if !jartist.is_null() {
                    ((**env).v1_1.DeleteLocalRef)(env, jartist);
                }
                if !jalbum.is_null() {
                    ((**env).v1_1.DeleteLocalRef)(env, jalbum);
                }
                if !jart.is_null() {
                    ((**env).v1_1.DeleteLocalRef)(env, jart);
                }
            });
        }
    }

    fn release_media() {
        let Some(jni) = MEDIA_JNI.get() else {
            return;
        };
        // SAFETY: `jni.vm`, `jni.cls`, and `jni.release_mid` are valid global JNI handles.
        unsafe {
            with_env(jni.vm, |env| {
                ((**env).v1_1.CallStaticVoidMethodA)(
                    env,
                    jni.cls,
                    jni.release_mid,
                    std::ptr::null(),
                );
                if ((**env).v1_2.ExceptionCheck)(env) == jni_sys::JNI_TRUE {
                    ((**env).v1_1.ExceptionClear)(env);
                }
            });
        }
    }

    /// Called by `FeatherspotActivity.onCreate` before `RuneActivity` starts the app,
    /// so `cpal`'s AAudio backend can query Android's `AudioManager` via `ndk-context`
    /// and `FeatherspotMedia` can update Android's `MediaSession`.
    #[unsafe(no_mangle)]
    pub unsafe extern "system" fn Java_io_github_kagarimimi2026_featherspot_FeatherspotActivity_nativeInitAndroidContext(
        env: *mut jni_sys::JNIEnv,
        _class: jni_sys::jclass,
        context: jni_sys::jobject,
    ) {
        if env.is_null() || context.is_null() {
            return;
        }
        INIT.call_once(|| {
            // SAFETY: `env` and `context` are valid JNI pointers passed by the ART runtime.
            unsafe {
                let mut vm: *mut jni_sys::JavaVM = std::ptr::null_mut();
                if ((**env).v1_1.GetJavaVM)(env, &mut vm) != jni_sys::JNI_OK || vm.is_null() {
                    return;
                }
                let global_ctx = ((**env).v1_1.NewGlobalRef)(env, context);
                if global_ctx.is_null() {
                    return;
                }
                ndk_context::initialize_android_context(
                    vm.cast::<c_void>(),
                    global_ctx.cast::<c_void>(),
                );

                // Bind FeatherspotMedia static methods on the UI classloader thread.
                let local_cls = ((**env).v1_1.FindClass)(
                    env,
                    c"io/github/kagarimimi2026/featherspot/FeatherspotMedia".as_ptr(),
                );
                if ((**env).v1_2.ExceptionCheck)(env) == jni_sys::JNI_TRUE || local_cls.is_null() {
                    ((**env).v1_1.ExceptionClear)(env);
                    return;
                }
                let global_cls = ((**env).v1_1.NewGlobalRef)(env, local_cls);
                ((**env).v1_1.DeleteLocalRef)(env, local_cls);
                if global_cls.is_null() {
                    return;
                }
                let update_mid = ((**env).v1_1.GetStaticMethodID)(
                    env,
                    global_cls,
                    c"update".as_ptr(),
                    c"(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;JJZF)V"
                        .as_ptr(),
                );
                let release_mid = ((**env).v1_1.GetStaticMethodID)(
                    env,
                    global_cls,
                    c"release".as_ptr(),
                    c"()V".as_ptr(),
                );
                if ((**env).v1_2.ExceptionCheck)(env) == jni_sys::JNI_TRUE
                    || update_mid.is_null()
                    || release_mid.is_null()
                {
                    ((**env).v1_1.ExceptionClear)(env);
                    return;
                }
                let _ = MEDIA_JNI.set(MediaJni {
                    vm,
                    cls: global_cls,
                    update_mid,
                    release_mid,
                });
                media_controls::set_bridge(update_media, release_media);
            }
        });
    }

    /// Called by `FeatherspotMedia` when the user taps Play/Pause, Next, Previous, or seeks
    /// in Android's lock screen / Quick Settings MediaSession controls.
    #[unsafe(no_mangle)]
    pub unsafe extern "system" fn Java_io_github_kagarimimi2026_featherspot_FeatherspotMedia_nativeOnMediaEvent(
        _env: *mut jni_sys::JNIEnv,
        _class: jni_sys::jclass,
        kind: jni_sys::jint,
        pos_ms: jni_sys::jlong,
    ) {
        let ev = match kind {
            0 => MediaEvent::PlayPause,
            1 => MediaEvent::Next,
            2 => MediaEvent::Previous,
            3 => MediaEvent::SeekTo(Duration::from_millis(pos_ms.max(0) as u64)),
            _ => return,
        };
        media_controls::dispatch_event(ev);
    }
}

#[cfg(target_os = "android")]
fn start() {
    featherspot::android_entry();
}

#[cfg(not(target_os = "android"))]
#[allow(dead_code)]
fn start() {
    let _ = featherspot::main_entry();
}

rune::android_main!(start);
