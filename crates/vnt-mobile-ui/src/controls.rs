use crate::app::{controller_pixels, post};
use dioxus::prelude::*;
use serde_json::{json, Value};
use vnt_mobile::model::AppState;

pub(crate) fn route(state: &AppState) -> Value {
    json!({"epoch":state.epoch,"streamId":state.active_stream,"generation":state.screen().and_then(|s|s["generation"].as_u64()).unwrap_or(0),"revision":state.revision})
}

#[component]
pub(crate) fn SessionControls(state: Signal<AppState>, view: Signal<Value>) -> Element {
    let current = state.read().clone();
    let can_input = current.can_input();
    let caps = current
        .info
        .as_ref()
        .and_then(|i| i["capabilities"].as_u64())
        .unwrap_or(0);
    let clipboard = can_input
        && current
            .info
            .as_ref()
            .is_some_and(|i| i["clipboardEnabled"].as_bool() == Some(true));
    let mut shortcuts = use_signal(|| false);
    let mut virtual_display = use_signal(|| false);
    let fullscreen = view.read()["fullscreen"].as_bool().unwrap_or(false);
    let trackpad = view.read()["trackpad"].as_bool().unwrap_or(false);
    let moving = view.read()["movePicture"].as_bool().unwrap_or(false);
    rsx! {
        nav {"aria-label":"画面与输入操作",
            for (action,label) in [("fullscreen",if fullscreen {"退出全屏"}else{"全屏"}),("fit","适应窗口"),("original","原始大小"),("trackpad",if trackpad {"触控板"}else{"直接触控"}),("movePicture",if moving {"停止移动画面"}else{"移动画面"})] {
                button {id:format!("view-{action}"),onclick:move|_|post(json!({"op":"uiView","action":action})),"{label}"}
            }
            button {id:"shortcut-toggle",disabled:!can_input,onclick:move|_|shortcuts.toggle(),"常用按键"}
            button {id:"clipboard-upload",disabled:!clipboard,onclick:move|_|post(json!({"op":"uiClipboard","action":"upload","epoch":state.read().epoch})),"剪贴板 ↑"}
            button {id:"clipboard-download",disabled:!clipboard,onclick:move|_|post(json!({"op":"uiClipboard","action":"download","epoch":state.read().epoch})),"剪贴板 ↓"}
            button {id:"virtual-display-toggle",disabled:!can_input || caps&32==0,onclick:move|_|virtual_display.toggle(),"虚拟屏"}
        }
        if *shortcuts.read() {
            nav {"aria-label":"常用按键",
                for (label,keys) in [("Esc",vec![1]),("Tab",vec![15]),("Enter",vec![28]),("Backspace",vec![14]),("Delete",vec![0x153]),("Ctrl+C",vec![29,46]),("Ctrl+V",vec![29,47]),("Ctrl+A",vec![29,30]),("Alt+Tab",vec![56,15]),("Win / Command",vec![0x15b]),("Command+V",vec![0x15b,47]),("F5",vec![63])] {
                    button {disabled:!can_input,onclick:move|_|post(json!({"op":"uiKeys","route":route(&state.read()),"keys":keys})),"{label}"}
                }
                if current.info.as_ref().is_some_and(|i|i["remoteSystem"]=="windows" && i["hostEdition"]=="installed") {
                    button {disabled:!can_input,onclick:move|_|post(json!({"op":"uiCommand","command":state.read().command("sas")})),"Ctrl+Alt+Del"}
                }
            }
        }
        if *virtual_display.read() && caps & 32 != 0 {
            {
                // The virtual display can be idle while the original screen is selected.
                let spec = current.screens.iter()
                    .map(|screen| &screen["virtualDisplay"])
                    .find(|spec| spec.is_object())
                    .unwrap_or(&Value::Null);
                let epoch = current.epoch;
                rsx! {
                    VirtualDisplayControls {
                        key: "{epoch}-{spec}",
                        state,
                        exclusive: caps & 64 != 0,
                        initial: spec.clone(),
                    }
                }
            }
        }
    }
}

#[component]
fn VirtualDisplayControls(state: Signal<AppState>, exclusive: bool, initial: Value) -> Element {
    let number = |field: &str, default| {
        initial[field]
            .as_u64()
            .filter(|&n| n > 0)
            .unwrap_or(default)
            .to_string()
    };
    let [local_width, local_height] = use_hook(controller_pixels);
    let mut width = use_signal(|| number("width", local_width.into()));
    let mut height = use_signal(|| number("height", local_height.into()));
    let mut hz = use_signal(|| number("hz", 60));
    let mut high = use_signal(|| initial["hiDpi"].as_bool().unwrap_or(false));
    let modes = if exclusive {
        vec![
            ("extend", "创建或调整扩展屏"),
            ("exclusive", "独占虚拟屏"),
            ("off", "关闭并恢复"),
        ]
    } else {
        vec![("extend", "创建或调整扩展屏"), ("off", "关闭并恢复")]
    };
    rsx! {section {"aria-label":"虚拟屏设置",
        nav {"aria-label":"虚拟屏分辨率",
            for (label, size) in [
                ("跟随主控", None), ("1080p", Some([1920,1080])), ("2K", Some([2560,1440])),
                ("4K", Some([3840,2160])), ("21:9", Some([3440,1440])), ("32:9", Some([5120,1440]))
            ] {
                button {onclick:move|_| {
                    let [w,h] = size.unwrap_or_else(controller_pixels);
                    width.set(w.to_string());
                    height.set(h.to_string());
                }, "{label}"}
            }
            button {onclick:move|_| {
                let w = width.read().clone();
                let h = height.read().clone();
                width.set(h);
                height.set(w);
            }, "旋转"}
        }
        div {class:"settings-grid",
            label {"宽度" input {r#type:"number",value:"{width}",oninput:move|e|width.set(e.value())}}
            label {"高度" input {r#type:"number",value:"{height}",oninput:move|e|height.set(e.value())}}
            label {"刷新率" select {value:"{hz}",onchange:move|e|hz.set(e.value()),for value in ["60","90","120","144"] {option {value,selected:hz.read().as_str()==value,"{value} Hz"}}}}
            label {class:"toggle",input {r#type:"checkbox",checked:*high.read(),onchange:move|e|high.set(e.checked())},"HiDPI"}
        }
        nav {for (mode,label) in modes {button {disabled:!state.read().can_input(),onclick:move|_|{
            let current=state.read();
            post(json!({"op":"uiCommand","command":current.command("resetInput")}));
            let options = if mode == "off" {
                json!({"mode":mode})
            } else {
                json!({
                    "mode":mode,
                    "width":width.read().parse::<u32>().unwrap_or(0),
                    "height":height.read().parse::<u32>().unwrap_or(0),
                    "hz":hz.read().parse::<u32>().unwrap_or(0),
                    "hiDpi":*high.read(),
                })
            };
            post(json!({"op":"uiCommand","command":{"op":"virtualDisplay","epoch":current.epoch,"options":options}}));
        },"{label}"}}}
    }}
}
