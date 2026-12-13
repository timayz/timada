//! Spike: pages declared in another crate, registered in this crate's
//! module router. A handler declared under `from` (the other crate's root
//! module) is given the module path it would have under this crate's root,
//! so its URL is derived the same way.

use std::borrow::Cow;

use topcoat::{
    context::{ContextMap, Cx},
    internal::inventory,
    router::{
        Body, Methods, ModulePage, ModuleRoute, ModuleRouterBuilder, Path, RouteFuture, RouteId,
        Segment, SegmentOptions,
    },
    view::BoxView,
};

struct Grafted<T> {
    inner: T,
    module_path: &'static str,
}

/// `module_path` under `from`, moved under `to`; `None` when it is not
/// under `from`.
fn moved(from: &str, to: &str, module_path: &str) -> Option<&'static str> {
    let rest = module_path.strip_prefix(from)?;
    if !(rest.is_empty() || rest.starts_with("::")) {
        return None;
    }
    Some(Box::leak(format!("{to}{rest}").into_boxed_str()))
}

impl ModulePage for Grafted<&'static dyn ModulePage> {
    fn id(&self) -> RouteId {
        self.inner.id()
    }
    fn methods(&self) -> Methods<'_> {
        self.inner.methods()
    }
    fn module_path(&self) -> &'static str {
        self.module_path
    }
    fn relative_path(&self) -> Option<&Path> {
        self.inner.relative_path()
    }
    fn context(&self) -> ContextMap {
        self.inner.context()
    }
    fn render<'a>(&'a self, cx: &'a Cx, body: Body) -> BoxView<'a> {
        self.inner.render(cx, body)
    }
}

impl ModuleRoute for Grafted<&'static dyn ModuleRoute> {
    fn id(&self) -> RouteId {
        self.inner.id()
    }
    fn methods(&self) -> Methods<'_> {
        self.inner.methods()
    }
    fn module_path(&self) -> &'static str {
        self.module_path
    }
    fn relative_path(&self) -> Option<&Path> {
        self.inner.relative_path()
    }
    fn context(&self) -> ContextMap {
        self.inner.context()
    }
    fn handle<'cx>(&'cx self, cx: &'cx Cx, body: Body) -> RouteFuture<'cx> {
        self.inner.handle(cx, body)
    }
}

/// The segments (`module_param!`, `segment!`) declared under `from`; they
/// go in before any page.
pub fn segments(mut builder: ModuleRouterBuilder, from: &str, to: &str) -> ModuleRouterBuilder {
    for segment in inventory::iter::<Segment>() {
        if let Some(module_path) = moved(from, to, segment.module_path()) {
            builder = builder.segment(Segment::new(
                module_path,
                SegmentOptions {
                    kind: segment.kind().copied(),
                    rename: segment.rename().map(|name| Cow::Owned(name.to_owned())),
                },
            ));
        }
    }
    builder
}

/// The pages and routes declared under `from`.
pub fn handlers(mut builder: ModuleRouterBuilder, from: &str, to: &str) -> ModuleRouterBuilder {
    for &inner in inventory::iter::<&'static dyn ModulePage>() {
        if let Some(module_path) = moved(from, to, inner.module_path()) {
            tracing::info!(module_path, "grafted page");
            builder = builder.page(Grafted { inner, module_path });
        }
    }
    for &inner in inventory::iter::<&'static dyn ModuleRoute>() {
        if let Some(module_path) = moved(from, to, inner.module_path()) {
            tracing::info!(module_path, "grafted route");
            builder = builder.route(Grafted { inner, module_path });
        }
    }
    builder
}
