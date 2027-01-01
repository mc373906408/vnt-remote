//! Desktop session orchestration shared by native viewers and foreign hosts.
pub mod client;
pub mod connections;
pub mod video;
use std::sync::Arc;
pub use vnt_host::{clipboard, link, server};
pub use vnt_proto::EventSink;

pub async fn prepare_overlay(
    links: &link::ServerLinks,
    target: &link::LinkTarget,
) -> Result<vnt_net::overlay::Prepared, String> {
    let link = links.select(target).await.map_err(|e| format!("{e:#}"))?;
    let peer = link
        .peer(&target.node)
        .await
        .map_err(|e| format!("{e:#}"))?;
    vnt_net::overlay::prepare(peer)
        .await
        .map_err(|e| e.to_string())
}

pub struct Session {
    pub handle: client::ClientHandle,
    pub info: client::ClientSessionInfo,
    pub video: Arc<video::VideoSession>,
}

pub async fn connect(
    params: client::ConnectParams,
    gpu: Arc<vnt_render::gpu::Gpu>,
    sink: Arc<dyn EventSink>,
    clipboard: Arc<clipboard::ClipboardService>,
    prepared: Option<vnt_net::overlay::Prepared>,
) -> Result<Session, String> {
    connect_with_cancel(
        params,
        gpu,
        sink,
        clipboard,
        prepared,
        tokio_util::sync::CancellationToken::new(),
    )
    .await
}

pub async fn connect_with_cancel(
    mut params: client::ConnectParams,
    gpu: Arc<vnt_render::gpu::Gpu>,
    sink: Arc<dyn EventSink>,
    clipboard: Arc<clipboard::ClipboardService>,
    prepared: Option<vnt_net::overlay::Prepared>,
    cancelled: tokio_util::sync::CancellationToken,
) -> Result<Session, String> {
    let prepare = async {
        params.validate()?;
        video::negotiate_on(&mut params, gpu.clone()).await?;
        if let Some(overlay) = &prepared {
            params.host = overlay.peer.ip().to_string();
            params.port = overlay.peer.port();
        }
        let hardware = params.hardware_codecs.clone();
        let events = sink.clone();
        let video = tokio::task::spawn_blocking(move || {
            let event = Arc::new(
                move |value: serde_json::Value| match value["type"].as_str() {
                    Some("rendererError") => {
                        events.emit_json("renderer://error", value.to_string())
                    }
                    Some("cursor" | "cursorMode") => {
                        events.emit_json("client://cursor", value.to_string())
                    }
                    _ => {}
                },
            );
            video::VideoSession::new_on(gpu, hardware, event)
        })
        .await
        .map_err(|e| e.to_string())??;
        Ok::<_, String>((params, video))
    };
    let (params, video) = tokio::select! {
        biased;
        _ = cancelled.cancelled() => return Err("连接已取消".into()),
        result = prepare => result?,
    };
    let (handle, info) = client::connect_with_media_and_cancel(
        sink,
        params,
        clipboard,
        prepared,
        Some(video.clone()),
        cancelled,
    )
    .await?;
    video
        .renderer
        .set_remote_cursor_visible(info.view_only || info.mouse_mode == "relative");
    video.set_control(handle.control_tx.clone());
    Ok(Session {
        handle,
        info,
        video,
    })
}

/// Shared defaults for native desktop and C callers. Validate before touching the network.
pub fn connection_params(options: serde_json::Value) -> Result<client::ConnectParams, String> {
    let mut values = serde_json::json!({"host":"","port":29875,"password":"","colorDepth":24,"showWallpaper":true,"dragFullWindows":false,
        "resolutionMode":"none","targetWidth":0,"targetHeight":0,"codecs":["h264","hevc","av1"],"hardwareCodecs":["h264","hevc","av1"],
        "fps":60,"bitrateKbps":30000,"clipboardEnabled":false,"audioEnabled":false});
    values.as_object_mut().unwrap().extend(
        options
            .as_object()
            .ok_or("expected connection options")?
            .clone(),
    );
    let params: client::ConnectParams =
        serde_json::from_value(values).map_err(|_| "invalid connection options")?;
    params.validate()?;
    Ok(params)
}
