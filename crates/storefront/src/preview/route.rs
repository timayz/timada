//! The preview's own addresses, under `{prefix}/preview`: the dashboard the
//! library calls ([`super::desk`]) and the pictures its pages show
//! ([`super::picture`]). One route takes everything below, registered by
//! [`RouterBuilderStoreExt::store`](crate::RouterBuilderStoreExt::store)
//! for a store that is a preview.

use futures_util::stream;
use topcoat_core::context::Cx;
use topcoat_core::error::{Error, Result};
use topcoat_router::{
    Body, HeaderValue, Methods, Path, PathBuf, Route, RouteFuture, RouteId, StatusCode,
    content::sse::{Event, KeepAlive, Sse},
    header::{CACHE_CONTROL, CONTENT_TYPE},
    path_param_segments,
    request::{headers, method, uri},
    response::{IntoResponse, Response},
    to_bytes,
};

use super::desk::Call;
use crate::store::Store;

/// The most a call to the preview's dashboard may carry: a review and its
/// photos, as the base lets a shopper send them.
const BODY_LIMIT: usize = 32 * 1024 * 1024;

/// `{prefix}/preview/{*rest}`, any method.
pub(crate) struct PreviewRoute {
    id: RouteId,
    path: PathBuf,
    store: Store,
}

impl PreviewRoute {
    pub(crate) fn new(store: &Store) -> Self {
        Self {
            id: RouteId::new(),
            path: Path::new(&format!("{}/preview/{{*rest}}", store.prefix())).to_owned(),
            store: store.clone(),
        }
    }
}

fn plain(status: StatusCode) -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = status;
    response
}

impl Route for PreviewRoute {
    fn id(&self) -> RouteId {
        self.id
    }

    fn methods(&self) -> Methods<'_> {
        Methods::Any
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn handle<'cx>(&'cx self, cx: &'cx Cx, body: Body) -> RouteFuture<'cx> {
        Box::pin(async move {
            // Each segment decoded on its own: an encoded slash stays in it.
            let rest = path_param_segments(cx, "rest")
                .collect::<Vec<_>>()
                .join("/");
            if let Some(file) = rest.strip_prefix("media/") {
                let Some(svg) = super::picture::svg(file) else {
                    return Ok(plain(StatusCode::NOT_FOUND));
                };
                let mut response = Response::new(Body::from(svg));
                let headers = response.headers_mut();
                headers.insert(CONTENT_TYPE, HeaderValue::from_static("image/svg+xml"));
                headers.insert(
                    CACHE_CONTROL,
                    HeaderValue::from_static("public, max-age=86400"),
                );
                return Ok(response);
            }
            let Some(path) = rest.strip_prefix("dashboard/store/") else {
                return Ok(plain(StatusCode::NOT_FOUND));
            };
            // What tells an open page that its order or its payment moved:
            // nothing moves here by itself, so the response is kept open
            // and says nothing, as a dashboard's does between two moves.
            if path.ends_with("/live") {
                let silent = stream::pending::<Result<Event>>();
                return Sse::new(silent)
                    .keep_alive(KeepAlive::new())
                    .into_response(cx);
            }
            let body = to_bytes(body, BODY_LIMIT).await?;
            let call = Call {
                method: method(cx),
                path,
                query: uri(cx).query().unwrap_or_default(),
                shopper: headers(cx)
                    .get("x-shopper-token")
                    .and_then(|value| value.to_str().ok()),
                body: &body,
            };
            let (status, body) = self
                .store
                .desk_answer(call)
                .await
                .map_err(Error::from_anyhow)?;
            let mut response = match body {
                Some(body) => {
                    let mut response = Response::new(Body::from(body.to_string()));
                    response
                        .headers_mut()
                        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
                    response
                }
                None => Response::new(Body::empty()),
            };
            *response.status_mut() = status;
            response
                .headers_mut()
                .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
            Ok(response)
        })
    }
}
