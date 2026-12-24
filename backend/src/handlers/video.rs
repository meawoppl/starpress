use crate::AppState;
use axum::body::Body;
use axum::extract::State;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::response::{IntoResponse, Response};
use bytes::{BufMut, Bytes, BytesMut};
use futures_util::stream;
use std::convert::Infallible;
use std::sync::Arc;

/// Live video as a multipart JPEG stream, which an `<img>` shows directly.
/// A slow viewer skips frames instead of falling behind.
pub async fn video(State(state): State<Arc<AppState>>) -> Response {
    let frames = state.frames.clone();
    let parts = stream::unfold(frames, |mut frames| async move {
        frames.changed().await.ok()?;
        let frame = frames.borrow_and_update().clone();
        let part = frame.map_or_else(Bytes::new, |f| {
            let head = format!(
                "--frame\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n",
                f.jpeg.len()
            );
            let mut b = BytesMut::with_capacity(head.len() + f.jpeg.len() + 2);
            b.put(head.as_bytes());
            b.put(&f.jpeg[..]);
            b.put(&b"\r\n"[..]);
            b.freeze()
        });
        Some((Ok::<_, Infallible>(part), frames))
    });
    let headers = [
        (CONTENT_TYPE, "multipart/x-mixed-replace; boundary=frame"),
        (CACHE_CONTROL, "no-store"),
    ];
    (headers, Body::from_stream(parts)).into_response()
}
