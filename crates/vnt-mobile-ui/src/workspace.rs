use crate::app::{post, workspace_id};
use dioxus::prelude::*;
use serde_json::{json, Value};
use vnt_mobile::{
    model::{AppState, Phase},
    workspace::{device_scope, Action, Workspace},
};

fn save(workspace: Signal<Workspace>, mut state: Signal<AppState>, action: Action) {
    let mut next = workspace.read().clone();
    match next.apply(action) {
        Ok(()) => {
            state.write().error.clear();
            post(json!({"op":"uiSaveConfig","config":next}));
        }
        Err(error) => state.write().error = error,
    }
}
fn connect(workspace: Signal<Workspace>, mut state: Signal<AppState>, device: Value) {
    let quality = workspace.read().effective_quality(&device);
    let keymap = workspace.read().keymap(Some(&device));
    state.write().begin_probe();
    post(json!({"op":"uiConnect","connection":device,"settings":quality,"keymap":keymap}));
}
fn text(value: &Value, key: &str, default: &str) -> String {
    value[key].as_str().unwrap_or(default).to_owned()
}

#[component]
fn Field(
    label: String,
    field_key: String,
    mut draft: Signal<Value>,
    #[props(default="text".to_string())] kind: String,
    #[props(default=String::new())] default: String,
) -> Element {
    let value = if kind == "number" {
        draft.read()[&field_key]
            .as_u64()
            .map(|n| n.to_string())
            .unwrap_or(default)
    } else {
        text(&draft.read(), &field_key, &default)
    };
    let key = field_key.clone();
    rsx! {label {"{label}" input {"data-field":"{field_key}",r#type:kind.clone(),value,autocomplete:"off",oninput:move |e| {let value=e.value();draft.write()[&key]=if kind=="number" {value.parse::<u64>().map(Value::from).unwrap_or(Value::Null)} else {value.into()};}}}}
}
#[component]
fn Choice(
    label: String,
    field_key: String,
    mut draft: Signal<Value>,
    options: Vec<(String, String)>,
    default: String,
) -> Element {
    let value = draft.read()[&field_key]
        .as_str()
        .map(str::to_owned)
        .or_else(|| draft.read()[&field_key].as_u64().map(|n| n.to_string()))
        .unwrap_or(default);
    rsx! {label {"{label}" select {"data-field":field_key.clone(),value,onchange:move|e|{let value=e.value();draft.write()[&field_key]=value.parse::<u64>().map(Value::from).unwrap_or_else(|_|value.into());},for (value,label) in options {option {value,"{label}"}}}}}
}
#[component]
fn Toggle(
    label: String,
    field_key: String,
    mut draft: Signal<Value>,
    #[props(default = true)] default: bool,
) -> Element {
    let checked = draft.read()[&field_key].as_bool().unwrap_or(default);
    rsx! {label {class:"toggle",input {r#type:"checkbox",checked,onchange:move|e|draft.write()[&field_key]=e.checked().into()},"{label}"}}
}
fn options(values: &[(&str, &str)]) -> Vec<(String, String)> {
    values
        .iter()
        .map(|(v, l)| (v.to_string(), l.to_string()))
        .collect()
}
#[component]
fn Quality(draft: Signal<Value>) -> Element {
    rsx! {div {class:"settings-grid",
        Choice {label:"视频编码",field_key:"codec",draft,default:"auto",options:options(&[("auto","自动"),("h264","H.264"),("hevc","H.265"),("av1","AV1")])}
        Choice {label:"被控端编码",field_key:"encoderMode",draft,default:"auto",options:options(&[("auto","自动"),("hardware","仅硬件"),("software","仅软件（Windows / Linux）")])}
        Choice {label:"目标帧率",field_key:"fps",draft,default:"30",options:options(&[("30","30 fps"),("60","60 fps"),("90","90 fps"),("120","120 fps"),("144","144 fps")])}
        Field {label:"码率（kbps）",field_key:"bitrate",kind:"number",default:"16000",draft}
        Choice {label:"颜色深度",field_key:"colorDepth",draft,default:"24",options:options(&[("15","15 位"),("16","16 位"),("24","24 位"),("32","32 位")])}
        Choice {label:"分辨率模式",field_key:"resolutionMode",draft,default:"scale",options:options(&[("none","不处理"),("scale","缩放"),("change","修改被控分辨率")])}
        Choice {label:"目标分辨率",field_key:"width",draft,default:"1920",options:options(&[("1280","1280 × 720"),("1920","1920 × 1080"),("2560","2560 × 1440"),("3840","3840 × 2160")])}
        Toggle {label:"音频播放",field_key:"audio",draft}
        Toggle {label:"剪贴板同步",field_key:"clipboard",draft}
        Toggle {label:"桌面背景",field_key:"showWallpaper",draft}
        Toggle {label:"拖动时显示窗口内容",field_key:"dragFullWindows",draft,default:false}
    }}
}
#[component]
fn KeymapEditor(mut draft: Signal<Value>) -> Element {
    let mut recording = use_signal(|| None::<(usize, bool)>);
    let rules = draft.read()["rules"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    rsx! {div {class:"keymap-editor",
        Choice {label:"映射预设",field_key:"preset",draft,default:"raw",options:options(&[("raw","原始物理键位"),("auto","按系统自动"),("macToPc","Mac → Windows / Linux"),("pcToMac","Windows / Linux → Mac")])}
        p {"自定义规则优先。支持 Ctrl+Space、CapsLock、Command+C 等单键或组合键。"}
        for (index,rule) in rules.iter().enumerate() {
            div {class:"mapping-rule",
                input {"aria-label":"来源键 {index}","data-key-recording":if *recording.read()==Some((index,false)) {"true"} else {"false"},value:text(rule,"from",""),oninput:move|e|draft.write()["rules"][index]["from"]=e.value().into()}
                button {onclick:move|_|{let next=if *recording.read()==Some((index,false)){None}else{Some((index,false))};recording.set(next)},"录制来源"}
                span {"→"}
                input {"aria-label":"目标键 {index}","data-key-recording":if *recording.read()==Some((index,true)) {"true"} else {"false"},value:text(rule,"to",""),oninput:move|e|draft.write()["rules"][index]["to"]=e.value().into()}
                button {onclick:move|_|{let next=if *recording.read()==Some((index,true)){None}else{Some((index,true))};recording.set(next)},"录制目标"}
                label {class:"toggle",input {r#type:"checkbox",checked:rule["enabled"].as_bool().unwrap_or(true),onchange:move|e|draft.write()["rules"][index]["enabled"]=e.checked().into()},"启用"}
                button {onclick:move|_| {draft.write()["rules"].as_array_mut().unwrap().remove(index);recording.set(None);},"删除规则"}
            }
        }
        if recording.read().is_some() {p {role:"status","点击对应输入框并按下要录制的按键；点击录制按钮结束。"}}
        button {id:"add-keymap-rule",disabled:rules.len()>=128,onclick:move|_|{if !draft.read()["rules"].is_array(){draft.write()["rules"]=json!([]);}draft.write()["rules"].as_array_mut().unwrap().push(json!({"from":"CapsLock","to":"Esc","enabled":true}));},"添加映射"}
        button {onclick:move|_|draft.set(json!({"preset":"raw","rules":[]})),"恢复原始键位"}
    }}
}

#[component]
pub(crate) fn WorkspacePanel(
    workspace: Signal<Workspace>,
    mut state: Signal<AppState>,
    saving: Signal<bool>,
) -> Element {
    let mut expanded = use_signal(|| false);
    let mut page = use_signal(|| "devices".to_string());
    let mut editor = use_signal(String::new);
    let mut draft = use_signal(|| json!({}));
    let mut quality = use_signal(|| json!({}));
    let mut mapping = use_signal(|| json!({"preset":"raw","rules":[]}));
    let mut scope = use_signal(|| "default".to_string());
    let mut servers = use_signal(String::new);
    let mut deletion = use_signal(|| None::<(bool, String)>);
    let connected = state.read().phase == Phase::Connected;
    let config = workspace.read().clone();
    rsx! {section {class:"workspace",
        if *saving.read() {p {role:"status","正在保存配置…"}}
        fieldset {disabled:*saving.read(),style:"border:0;padding:0;margin:0;min-width:0",
        if connected {button {id:"workspace-toggle",onclick:move|_|expanded.toggle(),"设备设置与键盘映射"}}
        if !connected || *expanded.read() {
            nav {"aria-label":"工作区导航",
                for (id,label) in [("devices","设备"),("networks","网络"),("settings","设置"),("keymaps","映射")] {button {id:format!("tab-{id}"),class:if page.read().as_str()==id {"selected"} else {""},onclick:move|_|{page.set(id.into());editor.set(String::new());deletion.set(None);if id=="settings"{quality.set(Value::Object(workspace.read().settings.clone()));}else if id=="keymaps" {scope.set("default".into());mapping.set(serde_json::to_value(workspace.read().keymap(None)).unwrap());}},"{label}"}}
            }
            if let Some((profile,id))=deletion.read().clone() {
                div {role:"alert",p {"确认删除此配置？"} button {class:"disconnect",onclick:move|_|{save(workspace,state,if profile{Action::DeleteProfile{id:id.clone()}}else{Action::DeleteDevice{id:id.clone()}});deletion.set(None);},"确认删除"}button {onclick:move|_|deletion.set(None),"取消删除"}}
            }
            if editor.read().as_str()=="device" {
                h3 {"设备配置"}
                div {class:"settings-grid",
                    Field {label:"设备名称",field_key:"name",draft}
                    if draft.read()["serverNodeId"].as_str().is_none() {Field {label:"设备地址",field_key:"host",draft}}
                    Field {label:"设备端口",field_key:"port",kind:"number",default:"29875",draft}
                    Field {label:"设备访问密码",field_key:"password",kind:"password",draft}
                }
                details {summary {"设备画质覆盖"}Quality {draft:quality}}
                button {onclick:move|_|{mapping.set(serde_json::to_value(workspace.read().keymap(Some(&draft.read()))).unwrap());scope.set("draft".into());editor.set("mapping".into());},"编辑设备映射"}
                button {id:"save-device",class:"primary",onclick:move|_|{let mut device=draft.read().clone();device["quality"]=quality.read().clone();save(workspace,state,Action::SaveDevice{device});},"保存设备"}
                button {onclick:move|_|editor.set(String::new()),"返回列表"}
            } else if editor.read().as_str()=="profile" {
                h3 {"网络配置"}
                div {class:"settings-grid",
                    Field {label:"网络名称",field_key:"name",draft}
                    Field {label:"本机名称",field_key:"deviceName",draft}
                    Choice {label:"接入方式",field_key:"mode",draft,default:"manual",options:options(&[("manual","手动配置"),("subscription","服务订阅")])}
                    if draft.read()["mode"].as_str()==Some("subscription") {Field {label:"订阅地址",field_key:"subscription",draft}} else {
                        label {"服务器地址，多个以逗号分隔" input {value:"{servers}",oninput:move|e|servers.set(e.value())}}
                        Field {label:"房间编号",field_key:"networkCode",draft}
                        Field {label:"本机连接 ID",field_key:"connectionId",draft}
                        Field {label:"加密密码",field_key:"encryptionPassword",kind:"password",draft}
                    }
                    Toggle {label:"启用网络",field_key:"enabled",draft,default:false}
                }
                button {id:"save-profile",class:"primary",onclick:move|_|{let mut profile=draft.read().clone();profile["servers"]=servers.read().split([',','，','\n']).map(str::trim).filter(|s|!s.is_empty()).map(Value::from).collect();save(workspace,state,Action::SaveProfile{profile});},"保存网络"}
                button {onclick:move|_|editor.set(String::new()),"返回网络"}
            } else if editor.read().as_str()=="mapping" || page.read().as_str()=="keymaps" {
                h3 {"键盘映射"}
                if scope.read().as_str()!="draft" {label {"应用范围" select {value:"{scope}",onchange:move|e|{let target=e.value();let w=workspace.read();let options=w.keymaps.get(&target).cloned().unwrap_or_else(||w.keymap(None));mapping.set(serde_json::to_value(options).unwrap());scope.set(target);},option {value:"default","全局默认"}for device in &config.connections {option {value:device_scope(device),{text(device,"name","未命名设备")}}}}}}
                KeymapEditor {draft:mapping}
                button {id:"save-keymap",class:"primary",onclick:move|_|{if scope.read().as_str()=="draft"{draft.write()["keymapDraft"]=mapping.read().clone();editor.set("device".into());}else{match serde_json::from_value(mapping.read().clone()){Ok(options)=>save(workspace,state,Action::SaveKeymap{scope:scope.read().clone(),options:Some(options)}),Err(error)=>state.write().error=error.to_string()}}},"保存映射"}
                if scope.read().starts_with("device/") {button {onclick:move|_|{save(workspace,state,Action::SaveKeymap{scope:scope.read().clone(),options:None});mapping.set(serde_json::to_value(workspace.read().keymap(None)).unwrap());},"继承全局映射"}}
            } else if page.read().as_str()=="settings" {
                h3 {"默认连接设置"}Quality {draft:quality}
                button {id:"save-settings",class:"primary",onclick:move|_|save(workspace,state,Action::SaveSettings{settings:quality.read().as_object().cloned().unwrap_or_default()}),"保存设置"}
                button {onclick:move|_|quality.set(json!({})),"恢复默认设置"}
            } else if page.read().as_str()=="networks" {
                button {id:"new-profile",onclick:move|_|{draft.set(json!({"id":workspace_id(),"name":"","mode":"manual","enabled":false,"connectionId":"100000001"}));servers.set("vnt2.rustvnt.com:29872".into());editor.set("profile".into());},"添加网络"}
                for profile in config.profiles {
                    {let edit=profile.clone();let toggle=profile.clone();let id=text(&profile,"id","");let enabled=profile["enabled"].as_bool().unwrap_or(false);rsx!{article {class:"device-card",strong {{text(&profile,"name","未命名网络")}}small {if enabled {"网络已启用"}else{"网络已停止"}}div {class:"row-actions",button {onclick:move|_|{draft.set(edit.clone());servers.set(edit["servers"].as_array().map(|a|a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(",")).unwrap_or_default());editor.set("profile".into());},"编辑网络"}button {onclick:move|_|{let mut p=toggle.clone();p["enabled"]=(!enabled).into();save(workspace,state,Action::SaveProfile{profile:p});},if enabled{"停止"}else{"启动"}}button {onclick:move|_|deletion.set(Some((true,id.clone()))),"删除网络"}}}}}
                }
                for network in state.read().networks.clone() {
                    article {class:"device-card",strong {{text(&network,"name","网络状态")}}small {{text(&network,"phase","未连接")} " " {text(&network,"error","")}}}
                }
            } else {
                button {id:"new-device",onclick:move|_|{draft.set(json!({"id":workspace_id(),"name":"","host":"","port":29875,"password":""}));quality.set(json!({}));editor.set("device".into());},"添加设备"}
                if config.connections.is_empty(){p {class:"muted","保存常用电脑，或从在线网络选择设备。"}}
                for device in config.connections {
                    {let entry=device.clone();let edit=device.clone();let id=text(&device,"id","");rsx!{article {class:"device-card",strong {{text(&device,"name","未命名设备")}}small {{text(&device,"host","VNT 设备")}}div {class:"row-actions",button {class:"primary",disabled:connected,onclick:move|_|connect(workspace,state,entry.clone()),"连接此设备"}button {onclick:move|_|{quality.set(edit["quality"].as_object().cloned().map(Value::Object).unwrap_or_else(||json!({})));draft.set(edit.clone());editor.set("device".into());},"编辑设备"}button {onclick:move|_|deletion.set(Some((false,id.clone()))),"删除设备"}}}}}
                }
                for network in state.read().networks.clone() {
                    if let Some(devices)=network["devices"].as_array() {
                        for device in devices {
                            {let entry=json!({"name":device["name"],"host":"vnt","port":29875,"serverConfigId":network["configId"],"serverNodeId":device["id"],"serverNetworkCode":network["networkCode"],"password":""});rsx!{article {class:"device-card",strong {{text(device,"name","在线设备")}}button {onclick:move|_|{let mut value=entry.clone();value["id"]=workspace_id().into();draft.set(value);quality.set(json!({}));editor.set("device".into());},"配置在线设备"}}}}
                        }
                    }
                }
            }
        }
    }}}
}
