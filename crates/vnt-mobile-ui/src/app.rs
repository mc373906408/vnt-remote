use dioxus::prelude::*;
use serde_json::{json, Value};
use std::cell::RefCell;
use vnt_mobile::model::{AppState, Phase};
use vnt_mobile::workspace::Workspace;
use wasm_bindgen::prelude::*;

#[wasm_bindgen(
    inline_js = "export function nativePost(json) { if (window.VntNative) window.VntNative.postMessage(json); else if (window.webkit?.messageHandlers?.vnt) window.webkit.messageHandlers.vnt.postMessage(json); }"
)]
extern "C" {
    #[wasm_bindgen(js_name = nativePost)]
    fn post_message(json: &str);
}
#[wasm_bindgen(inline_js = "
        export function workspaceId() {
            return globalThis.crypto.randomUUID?.() || Array.from(globalThis.crypto.getRandomValues(new Uint32Array(4)), n => n.toString(16)).join('-');
        }
        export function screenPixels(vertical) {
            const side = vertical ? window.screen?.height : window.screen?.width;
            return Math.round(side * (window.devicePixelRatio || 1));
        }
    ")]
extern "C" {
    #[wasm_bindgen(js_name = workspaceId)]
    pub(crate) fn workspace_id() -> String;
    #[wasm_bindgen(js_name = screenPixels)]
    fn screen_pixels(vertical: bool) -> u32;
}

pub(crate) fn controller_pixels() -> [u32; 2] {
    vnt_mobile::model::controller_size([screen_pixels(false), screen_pixels(true)])
}
thread_local! { static STATE: RefCell<Option<Signal<AppState>>> = const { RefCell::new(None) }; }
thread_local! { static WORKSPACE: RefCell<Option<Signal<Workspace>>> = const { RefCell::new(None) }; }
thread_local! { static SAVING: RefCell<Option<Signal<bool>>> = const { RefCell::new(None) }; }
thread_local! { static VIEW: RefCell<Option<Signal<Value>>> = const { RefCell::new(None) }; }
pub(crate) fn post(mut value: Value) {
    if value["op"] == "uiConnect" {
        value["connection"]["controllerPixels"] = json!(controller_pixels());
    }
    if value["op"].as_str() == Some("uiSaveConfig") {
        let duplicate = SAVING.with(|slot| {
            if let Some(mut signal) = *slot.borrow() {
                if *signal.read() {
                    return true;
                }
                signal.set(true);
            }
            false
        });
        if duplicate {
            return;
        }
    }
    post_message(&value.to_string());
}
fn command(state: &AppState, op: &str) {
    post(json!({"op":"uiCommand","command":state.command(op)}));
}

#[wasm_bindgen]
pub fn native_event(event: &str, payload: &str) {
    if event == "ui://view" {
        if let Ok(value) = serde_json::from_str::<Value>(payload) {
            VIEW.with(|slot| {
                if let Some(mut signal) = *slot.borrow() {
                    signal.set(value);
                }
            });
        }
        return;
    }
    if matches!(event, "ui://workspace" | "ui://workspaceError") {
        SAVING.with(|slot| {
            if let Some(mut signal) = *slot.borrow() {
                signal.set(false);
            }
        });
    }
    if event == "ui://workspace" {
        let parsed = serde_json::from_str::<Workspace>(payload).map_err(|e| e.to_string());
        match parsed {
            Ok(value) => {
                STATE.with(|slot| {
                    if let Some(signal) = *slot.borrow() {
                        let state = signal.read();
                        if state.phase == Phase::Connected {
                            let options = value
                                .keymaps
                                .get(&state.active_keymap_scope)
                                .cloned()
                                .unwrap_or_else(|| value.keymap(None));
                            let mut command = state.command("keymap");
                            command["options"] = serde_json::to_value(options).unwrap();
                            post(json!({"op":"uiCommand","command":command}));
                        }
                    }
                });
                WORKSPACE.with(|slot| {
                    if let Some(mut signal) = *slot.borrow() {
                        *signal.write() = value;
                    }
                });
            }
            Err(error) => STATE.with(|slot| {
                if let Some(mut signal) = *slot.borrow() {
                    signal.write().error = error;
                }
            }),
        }
        return;
    }
    STATE.with(|slot| {
        if let Some(mut signal) = *slot.borrow() {
            let mut state = signal.write();
            if event == "ui://notice" {
                if let Ok(value) = serde_json::from_str::<Value>(payload) {
                    state.status = value["message"].as_str().unwrap_or("").into();
                }
            } else if event == "ui://workspaceError" {
                state.error = serde_json::from_str::<Value>(payload)
                    .ok()
                    .and_then(|v| v["reason"].as_str().map(str::to_owned))
                    .unwrap_or_else(|| "配置保存失败".into());
            } else if event == "ui://foreground" {
                if let Ok(v) = serde_json::from_str::<Value>(payload) {
                    state.foreground = v["visible"].as_bool().unwrap_or(false);
                }
            } else if event == "ui://snapshot" {
                if let Ok(snapshot) = serde_json::from_str::<AppState>(payload) {
                    *state = snapshot;
                }
            } else if let Err(reason) = state.apply_event(event, payload) {
                state.error = reason;
            }
        }
    });
}
#[wasm_bindgen(start)]
pub fn start() {
    dioxus::launch(App);
}

#[component]
fn App() -> Element {
    let mut state = use_signal(AppState::default);
    let workspace = use_signal(Workspace::default);
    let saving = use_signal(|| false);
    let view = use_signal(|| json!({}));
    let mut host = use_signal(String::new);
    let mut port = use_signal(|| "29875".to_string());
    let mut password = use_signal(String::new);
    let mut text = use_signal(String::new);
    use_hook(move || STATE.with(|slot| *slot.borrow_mut() = Some(state)));
    use_hook(move || WORKSPACE.with(|slot| *slot.borrow_mut() = Some(workspace)));
    use_hook(move || SAVING.with(|slot| *slot.borrow_mut() = Some(saving)));
    use_hook(move || VIEW.with(|slot| *slot.borrow_mut() = Some(view)));
    use_effect(move || post(json!({"op":"uiReady"})));
    let current = state.read().clone();
    let connected = current.phase == Phase::Connected;
    let busy = matches!(current.phase, Phase::Probing | Phase::Connecting);
    let can_input = current.can_input();
    let status = current.status.clone();
    let error = current.error.clone();
    let decoder = current.decoder.clone();
    let fps = current.render_stats["renderFps"].as_u64().unwrap_or(0);
    let frames = current.render_stats["framesTotal"].as_u64().unwrap_or(0);
    let epoch = current.epoch;
    rsx! {
        main {class:if connected && view.read()["fullscreen"].as_bool()==Some(true) {"fullscreen"}else{""},
            header {
                div { class: "brand", span { class: "brand-mark", "V" } div { strong { "VNT Remote" } small { "随时连接你的电脑" } } }
                span { id: "connection-status", class: if connected {"status online"} else {"status"}, "{status}" }
            }
            section { id: "native-video", "aria-label": "原生远程桌面画面",
                if !connected { div { class: "video-placeholder", strong { "连接你的电脑" } p { "输入地址开始远程控制" } } }
            }
            section { class: "panel",
                if !connected && !busy {
                    form {
                        onsubmit: move |event| {
                            event.prevent_default();
                            let address = host.read().trim().to_string();
                            let parsed = port.read().parse::<u16>();
                            if address.is_empty() || parsed.is_err() || parsed == Ok(0) { state.write().error = "请输入有效地址和端口".into(); return; }
                            state.write().begin_probe();
                            post(json!({"op":"uiConnect","connection":{"host":address,"port":parsed.unwrap(),"password":password.read().clone(),"name":address},"settings":workspace.read().settings,"keymap":workspace.read().keymap(None)}));
                            password.set(String::new());
                        },
                        div { class: "address-row",
                            label { class: "host-field", "电脑地址" input { id: "host", placeholder: "192.168.1.10", value: "{host}", autocomplete: "off", oninput: move |e| host.set(e.value()) } }
                            label { class: "port-field", "端口" input { id: "port", inputmode: "numeric", value: "{port}", oninput: move |e| port.set(e.value()) } }
                        }
                        div { class: "address-row",
                            label { class: "host-field", "访问密码" input { id: "password", r#type: "password", value: "{password}", autocomplete: "off", oninput: move |e| password.set(e.value()) } }
                            button { id: "connect", r#type: "submit", class: "primary", "连接" }
                        }
                    }
                }
                if connected {
                    crate::controls::SessionControls {state,view}
                    nav { "aria-label": "会话工具栏",
                        button { id: "keyboard", disabled: !can_input, onclick: move |_| post(json!({"op":"uiKeyboard"})), "键盘" }
                        button { id: "refresh", onclick: move |_| command(&state.read(),"keyframe"), "刷新画面" }
                        button { id: "reset-input", disabled: !can_input, onclick: move |_| command(&state.read(),"resetInput"), "释放按键" }
                        for screen in current.screens.iter().filter(|s| s["available"].as_bool() == Some(true)) {
                            {
                                let id = screen["streamId"].as_u64().unwrap_or(0);
                                let label = screen["name"].as_str().unwrap_or("屏幕").to_string();
                                rsx! { button { class: if id == current.active_stream as u64 {"selected"} else {""}, onclick: move |_| { let mut cmd=state.read().command("selectScreen");cmd["streamId"]=id.into();post(json!({"op":"uiCommand","command":cmd})); }, "{label}" } }
                            }
                        }
                    }
                    div { class: "text-row",
                        textarea { id: "remote-text", "aria-label": "发送到远端的文字", placeholder: "输入文字，支持中文输入法", rows: "1", disabled: !can_input, value: "{text}", oninput: move |e| text.set(e.value()) }
                        button { id: "send-text", disabled: !can_input || text.read().is_empty(), onclick: move |_| { post(json!({"op":"uiText","text":text.read().clone()})); text.set(String::new()); }, "发送文字" }
                    }
                }
                if connected || busy { button { id: "disconnect", class: "disconnect", onclick: move |_| post(json!({"op":"uiDisconnect"})), "断开连接" } }
                if !busy {crate::workspace::WorkspacePanel {workspace,state,saving}}
                if !error.is_empty() { p { id: "session-error", role: "alert", "{error}" } }
                footer { id: "media-stats", "{decoder} · {fps} FPS · {frames} 帧" span { id: "session-epoch", "会话 {epoch}" } }
            }
        }
    }
}
