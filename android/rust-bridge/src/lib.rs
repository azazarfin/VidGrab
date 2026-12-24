//! JNI bridge embedding the Pure-Rust `vidgrab-engine` directly inside the VidGrab Android app.
//! Exposes Protocol v1 dispatch, real-time push events, SHA-256 managed tool installation/updates,
//! and cURL/fetch snippet parsing with zero lock contention across concurrent UI & worker threads.

use jni::objects::{GlobalRef, JClass, JObject, JString, JValue};
use jni::sys::jstring;
use jni::{JNIEnv, JavaVM};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock, RwLock};
use vidgrab_engine::{parse_curl_command, EngineConfig, RustEngine};

static ENGINE_STATE: OnceLock<RwLock<Option<Arc<RustEngine>>>> = OnceLock::new();

fn state_lock() -> &'static RwLock<Option<Arc<RustEngine>>> {
    ENGINE_STATE.get_or_init(|| RwLock::new(None))
}

fn current_engine() -> Option<Arc<RustEngine>> {
    state_lock().read().ok().and_then(|g| g.clone())
}

fn jstring_to_rust(env: &mut JNIEnv, input: JString) -> Result<String, String> {
    if input.is_null() {
        return Err("Null string argument".to_owned());
    }
    env.get_string(&input)
        .map(|s| s.into())
        .map_err(|e| format!("Invalid JNI string: {e}"))
}

fn rust_to_jstring(env: &mut JNIEnv, value: &str) -> jstring {
    env.new_string(value)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

fn set_optional_env(key: &str, value: &Option<String>) {
    if let Some(v) = value {
        let trimmed = v.trim();
        if !trimmed.is_empty() {
            std::env::set_var(key, trimmed);
        }
    }
}

#[derive(Deserialize)]
struct AndroidInitConfig {
    data_dir: String,
    download_dir: String,
    #[serde(default)]
    extra_tool_dirs: Vec<String>,
    #[serde(default)]
    python_bin: Option<String>,
    #[serde(default)]
    python_home: Option<String>,
    #[serde(default)]
    ld_library_path: Option<String>,
    #[serde(default)]
    ssl_cert_file: Option<String>,
    #[serde(default)]
    home_dir: Option<String>,
    #[serde(default)]
    temp_dir: Option<String>,
    #[serde(default)]
    xdg_cache_home: Option<String>,
}

fn snapshot_tools_json(engine: &RustEngine) -> Value {
    let managed = engine.inspect_tools();
    let active = engine.refresh_tools();
    json!({
        "ok": true,
        "instance_id": engine.instance_id(),
        "tools_dir": managed.tools_dir,
        "platform": managed.platform,
        "managed_tools": managed.tools,
        "checks": active.checks,
        "versions": active.versions,
    })
}

#[no_mangle]
pub extern "system" fn Java_com_vidgrab_android_engine_VidGrabEngineBridge_nativeInit(
    mut env: JNIEnv,
    _class: JClass,
    config_json: JString,
    listener_obj: JObject,
) -> jstring {
    let raw = match jstring_to_rust(&mut env, config_json) {
        Ok(s) => s,
        Err(e) => return rust_to_jstring(&mut env, &json!({"ok": false, "error": e}).to_string()),
    };

    let cfg: AndroidInitConfig = match serde_json::from_str(&raw) {
        Ok(c) => c,
        Err(e) => {
            return rust_to_jstring(
                &mut env,
                &json!({"ok": false, "error": format!("Invalid init config JSON: {e}")}).to_string(),
            )
        }
    };

    // Configure Android sidecar runtime environment variables before tool discovery.
    set_optional_env("VIDGRAB_PYTHON_BIN", &cfg.python_bin);
    set_optional_env("VIDGRAB_PYTHONHOME", &cfg.python_home);
    set_optional_env("VIDGRAB_TOOL_LD_LIBRARY_PATH", &cfg.ld_library_path);
    set_optional_env("VIDGRAB_SSL_CERT_FILE", &cfg.ssl_cert_file);
    set_optional_env("VIDGRAB_TOOL_HOME", &cfg.home_dir);
    set_optional_env("VIDGRAB_TOOL_TMPDIR", &cfg.temp_dir);
    set_optional_env("VIDGRAB_TOOL_XDG_CACHE_HOME", &cfg.xdg_cache_home);

    // Prepare optional JVM callback for real-time engine change events.
    let callback_target: Option<(JavaVM, GlobalRef)> = if !listener_obj.is_null() {
        match (env.get_java_vm(), env.new_global_ref(listener_obj)) {
            (Ok(vm), Ok(gref)) => Some((vm, gref)),
            _ => None,
        }
    } else {
        None
    };

    // Shut down any previous instance cleanly before starting the new one.
    if let Ok(mut guard) = state_lock().write() {
        if let Some(prev) = guard.take() {
            prev.shutdown();
        }
    }

    let engine = match RustEngine::start(EngineConfig {
        data_dir: PathBuf::from(&cfg.data_dir),
        download_dir: PathBuf::from(&cfg.download_dir),
        extra_tool_dirs: cfg.extra_tool_dirs.into_iter().map(PathBuf::from).collect(),
    }) {
        Ok(e) => Arc::new(e),
        Err(e) => return rust_to_jstring(&mut env, &json!({"ok": false, "error": e}).to_string()),
    };

    if let Some((vm, gref)) = callback_target {
        let listener: Arc<dyn Fn(&'static str) + Send + Sync> = Arc::new(move |topic: &'static str| {
            if let Ok(mut thread_env) = vm.attach_current_thread_as_daemon() {
                if let Ok(jtopic) = thread_env.new_string(topic) {
                    let _ = thread_env.call_method(
                        gref.as_obj(),
                        "onEngineEvent",
                        "(Ljava/lang/String;)V",
                        &[JValue::Object(&jtopic)],
                    );
                    if thread_env.exception_check().unwrap_or(false) {
                        let _ = thread_env.exception_clear();
                    }
                }
            }
        });
        engine.set_change_listener(Some(listener));
    }

    let reply = snapshot_tools_json(&engine);

    if let Ok(mut guard) = state_lock().write() {
        *guard = Some(engine);
    }

    rust_to_jstring(&mut env, &reply.to_string())
}

#[no_mangle]
pub extern "system" fn Java_com_vidgrab_android_engine_VidGrabEngineBridge_nativeDispatchV1(
    mut env: JNIEnv,
    _class: JClass,
    request_json: JString,
) -> jstring {
    let raw = match jstring_to_rust(&mut env, request_json) {
        Ok(s) => s,
        Err(e) => {
            return rust_to_jstring(
                &mut env,
                &json!({
                    "protocol_version": 1,
                    "ok": false,
                    "error": { "code": "BAD_REQUEST", "message": e, "provenance": "local" }
                })
                .to_string(),
            )
        }
    };

    let Some(engine) = current_engine() else {
        return rust_to_jstring(
            &mut env,
            &json!({
                "protocol_version": 1,
                "ok": false,
                "error": { "code": "ENGINE_UNAVAILABLE", "message": "VidGrab engine is not initialized", "provenance": "local" }
            })
            .to_string(),
        );
    };

    let req: Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(e) => {
            return rust_to_jstring(
                &mut env,
                &json!({
                    "protocol_version": 1,
                    "ok": false,
                    "error": { "code": "BAD_REQUEST", "message": format!("Invalid JSON request: {e}"), "provenance": "local" }
                })
                .to_string(),
            )
        }
    };

    let resp = engine.dispatch_v1(&req);
    rust_to_jstring(&mut env, &resp.to_string())
}

#[no_mangle]
pub extern "system" fn Java_com_vidgrab_android_engine_VidGrabEngineBridge_nativeInspectTools(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    let Some(engine) = current_engine() else {
        return rust_to_jstring(
            &mut env,
            &json!({"ok": false, "error": "VidGrab engine is not initialized"}).to_string(),
        );
    };
    let reply = snapshot_tools_json(&engine);
    rust_to_jstring(&mut env, &reply.to_string())
}

#[no_mangle]
pub extern "system" fn Java_com_vidgrab_android_engine_VidGrabEngineBridge_nativeRefreshTools(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    let Some(engine) = current_engine() else {
        return rust_to_jstring(
            &mut env,
            &json!({"ok": false, "error": "VidGrab engine is not initialized"}).to_string(),
        );
    };
    let reply = snapshot_tools_json(&engine);
    rust_to_jstring(&mut env, &reply.to_string())
}

#[no_mangle]
pub extern "system" fn Java_com_vidgrab_android_engine_VidGrabEngineBridge_nativeInstallTool(
    mut env: JNIEnv,
    _class: JClass,
    tool_id: JString,
    progress_callback: JObject,
) -> jstring {
    let id = match jstring_to_rust(&mut env, tool_id) {
        Ok(s) => s,
        Err(e) => return rust_to_jstring(&mut env, &json!({"ok": false, "error": e}).to_string()),
    };
    let Some(engine) = current_engine() else {
        return rust_to_jstring(
            &mut env,
            &json!({"ok": false, "error": "VidGrab engine is not initialized"}).to_string(),
        );
    };

    let cb_target: Option<(JavaVM, GlobalRef)> = if !progress_callback.is_null() {
        match (env.get_java_vm(), env.new_global_ref(progress_callback)) {
            (Ok(vm), Ok(gref)) => Some((vm, gref)),
            _ => None,
        }
    } else {
        None
    };

    let result = engine.install_tool(&id, move |ev| {
        if let Some((ref vm, ref gref)) = cb_target {
            if let Ok(mut thread_env) = vm.attach_current_thread_as_daemon() {
                if let Ok(payload) = serde_json::to_string(&ev) {
                    if let Ok(jpayload) = thread_env.new_string(&payload) {
                        let _ = thread_env.call_method(
                            gref.as_obj(),
                            "onToolProgress",
                            "(Ljava/lang/String;)V",
                            &[JValue::Object(&jpayload)],
                        );
                        if thread_env.exception_check().unwrap_or(false) {
                            let _ = thread_env.exception_clear();
                        }
                    }
                }
            }
        }
    });

    match result {
        Ok(version) => rust_to_jstring(
            &mut env,
            &json!({
                "ok": true,
                "version": version,
                "tools": snapshot_tools_json(&engine),
            })
            .to_string(),
        ),
        Err(err) => rust_to_jstring(&mut env, &json!({"ok": false, "error": err}).to_string()),
    }
}

#[no_mangle]
pub extern "system" fn Java_com_vidgrab_android_engine_VidGrabEngineBridge_nativeRemoveTool(
    mut env: JNIEnv,
    _class: JClass,
    tool_id: JString,
) -> jstring {
    let id = match jstring_to_rust(&mut env, tool_id) {
        Ok(s) => s,
        Err(e) => return rust_to_jstring(&mut env, &json!({"ok": false, "error": e}).to_string()),
    };
    let Some(engine) = current_engine() else {
        return rust_to_jstring(
            &mut env,
            &json!({"ok": false, "error": "VidGrab engine is not initialized"}).to_string(),
        );
    };
    match engine.remove_managed_tool(&id) {
        Ok(removed) => rust_to_jstring(
            &mut env,
            &json!({
                "ok": true,
                "removed": removed,
                "tools": snapshot_tools_json(&engine),
            })
            .to_string(),
        ),
        Err(err) => rust_to_jstring(&mut env, &json!({"ok": false, "error": err}).to_string()),
    }
}

#[no_mangle]
pub extern "system" fn Java_com_vidgrab_android_engine_VidGrabEngineBridge_nativeParseCurl(
    mut env: JNIEnv,
    _class: JClass,
    snippet: JString,
) -> jstring {
    let raw = match jstring_to_rust(&mut env, snippet) {
        Ok(s) => s,
        Err(_) => return rust_to_jstring(&mut env, &json!({"ok": false}).to_string()),
    };
    match parse_curl_command(&raw) {
        Some(parsed) => rust_to_jstring(
            &mut env,
            &json!({
                "ok": true,
                "url": parsed.url,
                "bearer_token": parsed.bearer_token,
                "headers": parsed.headers,
                "referer": parsed.referer,
                "user_agent": parsed.user_agent,
            })
            .to_string(),
        ),
        None => rust_to_jstring(&mut env, &json!({"ok": false}).to_string()),
    }
}

#[no_mangle]
pub extern "system" fn Java_com_vidgrab_android_engine_VidGrabEngineBridge_nativeShutdown(
    _env: JNIEnv,
    _class: JClass,
) {
    if let Ok(mut guard) = state_lock().write() {
        if let Some(prev) = guard.take() {
            prev.shutdown();
        }
    }
}
